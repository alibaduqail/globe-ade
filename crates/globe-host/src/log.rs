//! A short log for the person who asks why an agent stopped: starts and stops.
//! What went wrong inside is in `crash.log`. Never a prompt, a reply, tool text, a code, a key or the path of a
//! project.

use std::{
    fs,
    io::Write,
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

/// The log and the one before it each hold at most about this much.
const LIMIT: u64 = 64 * 1024;

#[derive(Clone)]
pub(crate) struct Log(pub PathBuf);

impl Log {
    /// A log that can't be written is no reason to stop, so errors go nowhere.
    pub fn line(&self, text: &str) {
        if fs::metadata(&self.0).is_ok_and(|file| file.len() > LIMIT) {
            let _ = fs::rename(&self.0, self.0.with_extension("log.old"));
        }
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let line = format!("{} {text}\n", now.map_or(0, |d| d.as_secs()));
        #[allow(clippy::disallowed_methods)] // Appends, to a file only the owner reads.
        let file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(&self.0);
        if let Ok(mut file) = file {
            let _ = file.write_all(line.as_bytes());
        }
    }
}
