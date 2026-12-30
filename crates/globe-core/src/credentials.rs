//! Named 1Password accounts and references belong to the local profile.
//! The provider's value is read only by its launch worker.
mod launch;
mod op;
use crate::policy::Driver;
pub(crate) use launch::Filter;
pub use launch::{Access, check_key, reserved, strip, terminal};
pub use op::{TIMEOUT, read};
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    sync::Mutex,
};

#[cfg(test)]
mod tests;

const FILE: &str = "credential-references.json";
const LIMIT: u64 = 256 * 1024;
const INVALID: &str = "Check the 1Password accounts and references in Settings → Secrets.";
const PRIVATE: &str = "Globe needs a private credential-references.json file in its profile.";
const STALE: &str = "Secrets changed. Reload the settings before saving.";
type Result<T> = std::result::Result<T, &'static str>;
static SAVING: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Agent {
    Claude,
    Codex,
}

impl Agent {
    pub fn driver(self) -> Driver {
        match self {
            Self::Claude => Driver::ClaudeAgent,
            Self::Codex => Driver::Codex,
        }
    }

    pub fn variable(self) -> &'static str {
        match self {
            Self::Claude => "ANTHROPIC_API_KEY",
            Self::Codex => "OPENAI_API_KEY",
        }
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub provider: String,
    pub reference: String,
}

#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    providers: BTreeMap<String, String>,
    projects: BTreeMap<String, BTreeMap<Agent, Binding>>,
}

pub fn check_reference(reference: &str) -> Result<()> {
    let valid = reference.len() <= 1024
        && reference.strip_prefix("op://").is_some_and(|path| {
            (3..=4).contains(&path.split('/').count())
                && path.split('/').all(|part| {
                    !matches!(part, "" | "." | "..")
                        && part.trim() == part
                        && !looks_like_token(part)
                        && part.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b' ' | b'-')
                        })
                })
        });
    valid
        .then_some(())
        .ok_or("Enter one op://vault/item/field reference, with an optional section.")
}

fn looks_like_token(text: &str) -> bool {
    text.split_ascii_whitespace().any(|word| {
        let lower = word.to_ascii_lowercase();
        (lower.starts_with("eyj") && word.matches('.').count() == 2)
            || [
                "ops_",
                "opsa_",
                "sk-",
                "sk_",
                "ghp_",
                "github_pat_",
                "glpat-",
                "xoxb-",
            ]
            .iter()
            .any(|prefix| lower.starts_with(prefix))
    })
}

fn check_account(account: &str) -> Result<()> {
    (account.len() <= 253
        && !looks_like_token(account)
        && account
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && account
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)))
    .then_some(())
    .ok_or("Enter a 1Password account shorthand, sign-in address without https://, or ID.")
}

fn check_name(name: &str) -> Result<()> {
    let valid = name.len() <= 64
        && !looks_like_token(name)
        && name.trim() == name
        && name
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" ._-".contains(&b));
    valid.then_some(()).ok_or("Name the provider using up to 64 letters, digits, spaces, periods, hyphens or underscores.")
}

impl Config {
    pub fn read(root: &Path) -> Result<Self> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let file = match rustix::fs::open(root.join(FILE), flags, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok(Self::default()),
            Err(_) => return Err(PRIVATE),
        };
        let meta = file.metadata().map_err(|_| PRIVATE)?;
        if !meta.is_file()
            || meta.len() > LIMIT
            || meta.mode() & 0o077 != 0
            || meta.nlink() != 1
            || meta.uid() != rustix::process::geteuid().as_raw()
        {
            return Err(PRIVATE);
        }
        let mut bytes = Vec::new();
        file.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| PRIVATE)?;
        if bytes.len() as u64 > LIMIT {
            return Err(PRIVATE);
        }
        let config: Self = crate::strict_json::parse(&bytes)
            .and_then(serde_json::from_value)
            .map_err(|_| INVALID)?;
        config.validate()?;
        Ok(config)
    }

    pub fn save(&self, root: &Path, expected: &Self) -> Result<()> {
        self.validate()?;
        let _locked = SAVING.lock().map_err(|_| PRIVATE)?;
        if Self::read(root)? != *expected {
            return Err(STALE);
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(|_| INVALID)?;
        if bytes.len() as u64 > LIMIT {
            return Err("Too many saved references.");
        }
        std::fs::create_dir_all(root).map_err(|_| PRIVATE)?;
        let mut temp = tempfile::NamedTempFile::new_in(root).map_err(|_| PRIVATE)?;
        temp.write_all(&bytes).map_err(|_| PRIVATE)?;
        temp.as_file().sync_all().map_err(|_| PRIVATE)?;
        temp.persist(root.join(FILE)).map_err(|_| PRIVATE)?;
        Ok(())
    }

    fn validate(&self) -> Result<()> {
        let mut names = std::collections::BTreeSet::new();
        for (name, account) in &self.providers {
            check_name(name)?;
            check_account(account)?;
            if !names.insert(name.to_ascii_lowercase()) {
                return Err(INVALID);
            }
        }
        for (project, entries) in &self.projects {
            if project.is_empty() || entries.is_empty() {
                return Err(INVALID);
            }
            for binding in entries.values() {
                if !self.providers.contains_key(&binding.provider) {
                    return Err(INVALID);
                }
                check_reference(&binding.reference)?;
            }
        }
        Ok(())
    }

    pub fn providers(&self) -> &BTreeMap<String, String> {
        &self.providers
    }

    pub fn add(&mut self, name: &str, account: &str) -> Result<()> {
        self.set_provider(None, name, account)
    }

    pub fn edit(&mut self, previous: &str, name: &str, account: &str) -> Result<()> {
        self.set_provider(Some(previous), name, account)
    }

    fn set_provider(&mut self, previous: Option<&str>, name: &str, account: &str) -> Result<()> {
        check_name(name)?;
        check_account(account)?;
        if self
            .providers
            .keys()
            .any(|n| Some(n.as_str()) != previous && n.eq_ignore_ascii_case(name))
        {
            return Err("Choose a different provider name.");
        }
        if let Some(old) = previous {
            self.providers.remove(old).ok_or(STALE)?;
            for field in self.projects.values_mut().flat_map(BTreeMap::values_mut) {
                if field.provider == old {
                    name.clone_into(&mut field.provider);
                }
            }
        }
        self.providers.insert(name.into(), account.into());
        Ok(())
    }

    pub fn uses(&self, name: &str) -> usize {
        self.projects
            .values()
            .flat_map(BTreeMap::values)
            .filter(|field| field.provider == name)
            .count()
    }

    pub fn remove(&mut self, name: &str) {
        self.providers.remove(name);
        self.projects.retain(|_, entries| {
            entries.retain(|_, field| field.provider != name);
            !entries.is_empty()
        });
    }

    pub fn bind(
        &mut self,
        project: &str,
        agent: Agent,
        provider: &str,
        reference: &str,
    ) -> Result<()> {
        if project.is_empty() || !self.providers.contains_key(provider) {
            return Err(INVALID);
        }
        check_reference(reference)?;
        self.projects.entry(project.into()).or_default().insert(
            agent,
            Binding {
                provider: provider.into(),
                reference: reference.into(),
            },
        );
        Ok(())
    }

    pub fn clear(&mut self, project: &str, agent: Agent) {
        if let Some(entries) = self.projects.get_mut(project) {
            entries.remove(&agent);
            if entries.is_empty() {
                self.projects.remove(project);
            }
        }
    }

    pub fn binding(&self, project: &str, agent: Agent) -> Option<&Binding> {
        self.projects.get(project)?.get(&agent)
    }
}
