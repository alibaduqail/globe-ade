//! The file that a board is read from. It only grows. An entry is on the disk
//! before anybody hears that it was accepted.

use super::fact::Entry;
use globe_core::workspace_files::{open_file, open_root};
use rustix::fs::{Mode, OFlags, openat};
use serde::Deserialize;
use std::{
    fs::{self, File},
    io::{self, Read as _, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub(super) struct Log {
    path: PathBuf,
    /// Made with the first entry, so that an unused board leaves no file.
    file: Option<File>,
    /// Where the last whole line ends. What a crash or a full disk left behind
    /// that is cut off before the next entry.
    end: u64,
}

/// What a file holds.
#[derive(Default)]
pub(super) struct Read {
    pub entries: Vec<Entry>,
    /// The highest number in use, also by lines that this build can't read.
    pub last: u64,
    /// How many whole lines this build can't read.
    pub unreadable: usize,
}

/// Enough of a line from a newer build to keep its number.
#[derive(Deserialize)]
struct Numbered {
    seq: u64,
}

fn checked(file: File) -> io::Result<File> {
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

/// Board files can be edited while Globe is closed. A link or a pipe must
/// never become an agent's project memory or an appendable history file.
pub(super) fn source(folder: &Path, name: &str) -> io::Result<File> {
    checked(open_file(&open_root(folder)?, name.as_ref())?)
}

fn contents(path: &Path) -> io::Result<Vec<u8>> {
    let folder = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let mut file = match source(folder, "log.jsonl") {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        file => file?,
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl Log {
    pub(super) fn open(folder: &Path) -> io::Result<(Self, Read)> {
        let path = folder.join("log.jsonl");
        let bytes = contents(&path)?;
        let end = bytes.iter().rposition(|byte| *byte == b'\n');
        let end = end.map_or(0, |at| at + 1);
        let read = read(bytes.get(..end).unwrap_or_default())?;
        let log = Self {
            path,
            file: None,
            end: end as u64,
        };
        Ok((log, read))
    }

    pub(super) fn clear(&mut self, folder: &Path) -> io::Result<()> {
        let empty = crate::saved_file::prepare(folder, |_| Ok(()))?;
        empty.as_file().sync_all()?;
        empty.persist(&self.path)?;
        // The old file handle still points at the previous inode.
        self.file = None;
        self.end = 0;
        Ok(())
    }

    pub(super) fn entries(&self) -> io::Result<Vec<Entry>> {
        let bytes = contents(&self.path)?;
        let end = usize::try_from(self.end).unwrap_or(usize::MAX);
        Ok(read(bytes.get(..end).unwrap_or(&bytes))?.entries)
    }

    /// Returns once the entry is on the disk. After an error it is not in the file.
    pub(super) fn append(&mut self, entry: &Entry) -> io::Result<()> {
        let mut line = serde_json::to_vec(entry)?;
        line.push(b'\n');
        let end = self.end;
        let file = self.file()?;
        if file.metadata()?.len() != end {
            file.set_len(end)?;
        }
        if let Err(error) = file.write_all(&line).and_then(|()| file.sync_data()) {
            // If this fails too, the next entry does it first.
            let _ = file.set_len(end);
            return Err(error);
        }
        self.end += line.len() as u64;
        Ok(())
    }

    fn file(&mut self) -> io::Result<&mut File> {
        match &mut self.file {
            Some(file) => Ok(file),
            none => {
                let folder = self.path.parent().unwrap_or(Path::new("."));
                fs::create_dir_all(folder)?;
                let directory = open_root(folder)?;
                let flags = OFlags::WRONLY
                    | OFlags::APPEND
                    | OFlags::CREATE
                    | OFlags::NOFOLLOW
                    | OFlags::CLOEXEC
                    | OFlags::NONBLOCK
                    | OFlags::NOCTTY;
                let file = checked(File::from(openat(
                    &directory,
                    "log.jsonl",
                    flags,
                    Mode::RUSR | Mode::WUSR,
                )?))?;
                // So that a power cut can't lose the name of a new file.
                directory.sync_all()?;
                Ok(none.insert(file))
            }
        }
    }
}

fn read(bytes: &[u8]) -> io::Result<Read> {
    let mut read = Read::default();
    // Unreadable lines since the last number. Each one had a number of its own.
    let mut lost = 0;
    for line in bytes.split_inclusive(|byte| *byte == b'\n') {
        // Numbers have no gaps, so one that doesn't follow is damaged too. Only a
        // damaged line before it can have swallowed others, and there can't be
        // more numbers than bytes.
        let follows = |seq: u64| {
            let most = match lost {
                0 => read.last + 1,
                _ => bytes.len() as u64,
            };
            (read.last + 1..=most).contains(&seq)
        };
        let number = serde_json::from_slice(line).ok();
        let Some(Numbered { seq }) = number.filter(|line: &Numbered| follows(line.seq)) else {
            read.unreadable += 1;
            lost += 1;
            continue;
        };
        read.last = seq;
        lost = 0;
        match serde_json::from_slice(line) {
            Ok(entry) => read.entries.push(entry),
            Err(_) => {
                // A newer cloud target cannot be interpreted as a local seat.
                // Leave the whole board untouched until this build knows it.
                if let Ok(raw) = serde_json::from_slice::<serde_json::Value>(line)
                    && (raw.get("cloud").is_some()
                        || raw
                            .get("fact")
                            .and_then(|v| v.as_str())
                            .is_some_and(|kind| kind.starts_with("cloud_")))
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "Unknown cloud board entry",
                    ));
                }
                read.unreadable += 1;
            }
        }
    }
    read.last += lost;
    Ok(read)
}
