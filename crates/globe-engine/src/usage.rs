//! What every turn cost, one line each in a file of its own. A line holds numbers
//! and names, and nothing of what was said. What happens to a thread later changes
//! nothing here.

pub mod limits;
mod prices;
pub use prices::Prices;

use crate::{accounts::Provider, saved_file};
use globe_core::usage::Tokens;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

const FILE: &str = "usage.jsonl";

/// A missing field on an older line says nothing about the backend. New lines
/// record null for the provider's own backend or the name of a custom one.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Backend {
    BuiltIn,
    Custom(String),
    #[default]
    #[serde(skip)]
    Unknown,
}

impl Backend {
    fn is_unknown(&self) -> bool {
        *self == Self::Unknown
    }
}

/// What one model used in one turn. The names are on disk, so never change one,
/// and give a new field a default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// When the turn ended, in milliseconds since 1970.
    pub at_ms: u64,
    pub project: PathBuf,
    pub thread: String,
    pub provider: Provider,
    #[serde(default, skip_serializing_if = "Backend::is_unknown")]
    pub backend: Backend,
    /// As the provider names it.
    pub model: String,
    #[serde(flatten)]
    pub tokens: Tokens,
}

/// Everything counted so far.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ledger {
    pub prices: Prices,
    pub cached_limits: std::collections::BTreeMap<Provider, limits::Snapshot>,
    /// Oldest first.
    pub entries: Vec<Entry>,
    /// The lines that can't be read. They stay in the file.
    pub unreadable: usize,
}

pub(crate) fn append(root: &Path, entry: &Entry) -> io::Result<()> {
    let path = root.join(FILE);
    // A crash or a full disk can leave half a line, which must not take this one.
    let mut line = match ends_in_a_line(&path)? {
        true => Vec::new(),
        false => vec![b'\n'],
    };
    serde_json::to_writer(&mut line, entry)?;
    line.push(b'\n');
    saved_file::append(&path, &line)
}

fn ends_in_a_line(path: &Path) -> io::Result<bool> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    if file.metadata()?.len() == 0 {
        return Ok(true);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0];
    file.read_exact(&mut last)?;
    Ok(last == *b"\n")
}

/// Reads all of it, so never call this on the UI thread.
pub fn read(root: &Path) -> io::Result<Ledger> {
    let settings = prices::Settings::read(root)?;
    let mut ledger = Ledger {
        prices: settings.prices(root),
        ..Ledger::default()
    };
    for provider in [Provider::Claude, Provider::Codex] {
        if let Ok(Some(plan)) = limits::read(root, provider) {
            ledger.cached_limits.insert(provider, plan);
        }
    }
    let text = match std::fs::read(root.join(FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(ledger),
        Err(error) => return Err(error),
    };
    for line in text.split(|byte| *byte == b'\n').filter(|l| !l.is_empty()) {
        match serde_json::from_slice(line) {
            Ok(mut entry) => {
                if settings.include(&mut entry) {
                    ledger.entries.push(entry)
                }
            }
            Err(_) => ledger.unreadable += 1,
        }
    }
    Ok(ledger)
}

#[cfg(test)]
mod tests {
    use super::{Backend, Entry, FILE, Ledger, append, read};
    use crate::accounts::Provider;
    use globe_core::usage::Tokens;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn entry(at_ms: u64) -> Entry {
        Entry {
            at_ms,
            project: "/work/bakery".into(),
            thread: "t".into(),
            provider: Provider::Codex,
            backend: Backend::Unknown,
            model: "gpt-6.3-astra".into(),
            tokens: Tokens {
                input: 1,
                output: 2,
                cache_read: 3,
                cache_write: 4,
            },
        }
    }

    #[test]
    fn a_line_on_disk_keeps_its_names() {
        let line = r#"{"at_ms":7,"project":"/work/bakery","thread":"t","provider":"Codex","model":"gpt-6.3-astra","input":1,"output":2,"cache_read":3,"cache_write":4}"#;
        assert_eq!(serde_json::to_string(&entry(7)).unwrap(), line);
        assert_eq!(serde_json::from_str::<Entry>(line).unwrap(), entry(7));
    }

    #[test]
    fn model_aliases_preserve_backend_identity_on_old_and_new_lines() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join(FILE);
        let mut row = entry(1);
        append(root.path(), &row).unwrap();
        row.backend = Backend::BuiltIn;
        append(root.path(), &row).unwrap();
        row.backend = Backend::Custom("local".into());
        append(root.path(), &row).unwrap();
        let original = fs::read(&file).unwrap();
        fs::write(
            root.path().join("usage-prices.json"),
            r#"{"usageModelAliases":{"gpt-6.3-astra":"alias"}}"#,
        )
        .unwrap();
        let ledger = read(root.path()).unwrap();
        assert_eq!(ledger.unreadable, 0);
        assert!(ledger.entries.iter().all(|e| e.model == "alias"));
        let backends: Vec<_> = ledger.entries.into_iter().map(|e| e.backend).collect();
        assert_eq!(
            backends,
            [
                Backend::Unknown,
                Backend::BuiltIn,
                Backend::Custom("local".into())
            ]
        );
        assert_eq!(fs::read(file).unwrap(), original);
    }

    #[test]
    fn codex_tokens_keep_the_backend_of_the_turn() {
        use crate::{
            archive::Worker,
            history::Record,
            models::{Catalog, Model},
            thread::Thread,
        };
        use globe_core::{runtime::Update, usage::Spent};

        let root = tempfile::tempdir().unwrap();
        let worker = Worker::start(root.path().to_owned());
        let catalog = Catalog::loading();
        let record = Record::new(root.path().join("project"));
        let mut thread = Thread::new(record, Some(worker.archive.clone()), Model::default());
        for backend in [Some("ollama".into()), None] {
            thread.set_model(
                &catalog,
                Model {
                    provider: Provider::Codex,
                    id: Some("same".into()),
                    backend,
                },
            );
            thread.receive(
                &catalog,
                [Update::Spent(Spent {
                    model: "same".into(),
                    tokens: entry(1).tokens,
                })],
            );
        }
        let ledger = worker.archive.usage().recv_blocking().unwrap().unwrap();
        assert_eq!(ledger.unreadable, 0);
        assert_eq!(ledger.entries.len(), 2);
        assert_eq!(ledger.entries[0].backend, Backend::Custom("ollama".into()));
        assert_eq!(ledger.entries[1].backend, Backend::BuiltIn);
        let lines = fs::read_to_string(root.path().join(FILE)).unwrap();
        let rows: Vec<serde_json::Value> = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows[0]["backend"], "ollama");
        assert_eq!(rows[1].get("backend"), Some(&serde_json::Value::Null));
    }

    #[test]
    fn a_damaged_line_costs_no_other_and_stays_in_the_file() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(read(root.path()).unwrap(), Ledger::default());
        append(root.path(), &entry(1)).unwrap();
        let file = root.path().join(FILE);
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // The disk was full in the middle of the second.
        let mut text = fs::read_to_string(&file).unwrap();
        text.push_str(r#"{"at_ms":2,"proj"#);
        fs::write(&file, &text).unwrap();
        append(root.path(), &entry(3)).unwrap();
        append(root.path(), &entry(4)).unwrap();

        let ledger = read(root.path()).unwrap();
        assert_eq!(ledger.entries, [entry(1), entry(3), entry(4)]);
        assert_eq!(ledger.unreadable, 1);
        assert!(fs::read_to_string(&file).unwrap().starts_with(&text));
    }
}
