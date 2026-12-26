//! What every turn cost, one line each in a file of its own. A line holds numbers
//! and names, and nothing of what was said. What happens to a thread later changes
//! nothing here.

use crate::{accounts::Provider, saved_file};
use globe_core::usage::Tokens;
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

const FILE: &str = "usage.jsonl";

/// What one model used in one turn. The names are on disk, so never change one,
/// and give a new field a default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// When the turn ended, in milliseconds since 1970.
    pub at_ms: u64,
    pub project: PathBuf,
    pub thread: String,
    pub provider: Provider,
    /// As the provider names it.
    pub model: String,
    #[serde(flatten)]
    pub tokens: Tokens,
}

/// Everything counted so far.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ledger {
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
pub(crate) fn read(root: &Path) -> io::Result<Ledger> {
    let text = match std::fs::read(root.join(FILE)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Ledger::default()),
        Err(error) => return Err(error),
    };
    let mut ledger = Ledger::default();
    for line in text.split(|byte| *byte == b'\n').filter(|l| !l.is_empty()) {
        match serde_json::from_slice(line) {
            Ok(entry) => ledger.entries.push(entry),
            Err(_) => ledger.unreadable += 1,
        }
    }
    Ok(ledger)
}

#[cfg(test)]
mod tests {
    use super::{Entry, FILE, Ledger, append, read};
    use crate::accounts::Provider;
    use globe_core::usage::Tokens;
    use std::{fs, os::unix::fs::PermissionsExt};

    fn entry(at_ms: u64) -> Entry {
        Entry {
            at_ms,
            project: "/work/bakery".into(),
            thread: "t".into(),
            provider: Provider::Codex,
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
