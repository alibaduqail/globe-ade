//! The agents each running Globe has started, so that the next one can end those
//! that a crash left behind.
//!
//! Every Globe keeps a file of its own under `running/` and holds a lock on it. The
//! system lets go of the lock however the process ends, so a file without one is
//! from a Globe that is gone. A Globe that quits deletes its file, so finding
//! one also means that the last run ended without quitting.

use crate::saved_file;
use globe_core::{process, runtime::Started};
use rustix::fs::{FlockOperation, flock};
use std::{
    fs::{self, File},
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
    thread,
    time::{Duration, Instant},
};
use uuid::Uuid;

const KIND: &str = "agents";
/// The longest that a new Globe waits for the processes it ended to be gone.
const GONE: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub(crate) struct Roster {
    path: PathBuf,
    /// Locked until the last clone is gone. One line per agent: its process id,
    /// then when that process started.
    file: Arc<Mutex<File>>,
}

impl Roster {
    pub fn open(root: &Path) -> io::Result<Self> {
        let folder = root.join("running");
        let file = saved_file::prepare(&folder, |_| Ok(()))?;
        // Before the file has its name, or another Globe could take it for a dead one's.
        flock(file.as_file(), FlockOperation::NonBlockingLockExclusive)?;
        let path = folder.join(format!("{}.{KIND}", Uuid::new_v4()));
        let file = file.persist_noclobber(&path)?;
        Ok(Self {
            path,
            file: Arc::new(Mutex::new(file)),
        })
    }

    pub fn note(self) -> Started {
        Box::new(move |id| {
            self.add(id).map_err(|error| {
                io::Error::other(format!(
                    "Globe couldn’t register the agent in {}. Nothing was sent. {error}",
                    self.path.display()
                ))
            })
        })
    }

    fn add(&self, id: u32) -> io::Result<()> {
        let birth = process::birth(id)
            .ok_or_else(|| io::Error::other("Couldn’t read the agent’s start time."))?;
        let mut file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        // A short write must not swallow the next agent’s record.
        file.write_all(format!("\n{id} {birth}").as_bytes())?;
        file.sync_data()?;
        // An open file can still accept writes after it has been moved or unlinked.
        let saved = fs::metadata(&self.path)?;
        let open = file.metadata()?;
        if (saved.dev(), saved.ino()) != (open.dev(), open.ino()) {
            return Err(io::Error::other("The agent registry was replaced."));
        }
        Ok(())
    }

    /// Every agent has ended, so there is nothing to clean up after this Globe.
    pub fn close(&self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Ends every agent whose Globe is gone, and waits until it is. Returns whether there was such a Globe.
/// It asks the system about each agent, but only after a crash.
pub(crate) fn end_leftovers(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root.join("running")) else {
        return false;
    };
    let mut crashed = false;
    let mut ended = Vec::new();
    for path in entries.flatten().map(|entry| entry.path()) {
        if path.extension().is_none_or(|kind| kind != KIND) {
            continue;
        }
        let Ok(file) = File::open(&path) else {
            continue;
        };
        // Its Globe is still running.
        if flock(&file, FlockOperation::NonBlockingLockExclusive).is_err() {
            continue;
        }
        // One that closed since the folder was listed has quit in good order.
        let Ok(agents) = fs::read_to_string(&path) else {
            continue;
        };
        crashed = true;
        for line in agents.lines() {
            if let Some((id, birth)) = line.split_once(' ')
                && let Ok(id) = id.parse()
                && process::end_leftover(id, birth)
            {
                eprintln!("Ended agent {id}, which an earlier Globe left running.");
                ended.push((id, birth.to_owned()));
            }
        }
        let _ = fs::remove_file(&path);
    }
    // One that is about to end can still write to its session.
    let deadline = Instant::now() + GONE;
    for (id, birth) in ended {
        while process::birth(id).as_ref() == Some(&birth) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(10));
        }
    }
    crashed
}

#[cfg(test)]
mod tests {
    use super::{File, Roster};

    #[test]
    fn a_failed_pid_write_refuses_registration() {
        let root = tempfile::tempdir().unwrap();
        let roster = Roster::open(root.path()).unwrap();
        // Reopen read-only so the write itself fails even when running as root.
        *roster.file.lock().unwrap() = File::open(&roster.path).unwrap();
        let error = roster.note()(std::process::id()).unwrap_err();
        assert!(error.to_string().contains(root.path().to_str().unwrap()));
    }
}
