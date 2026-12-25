//! The only file kept here about another computer: what was typed and not sent,
//! and the prompts whose result is not known yet.

use crate::{models::Model, saved_file};
use globe_core::runtime::Permissions;
use globe_protocol::{MessageId, SpaceId, ThreadId};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    /// By the id of the copy.
    threads: BTreeMap<String, Kept>,
}

/// What is kept about one thread.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Kept {
    /// Absent for a thread that only this window has.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub there: Option<ThreadId>,
    pub space: SpaceId,
    #[serde(default)]
    pub draft: String,
    /// What the user chose for a new thread.
    #[serde(default)]
    pub model: Option<Model>,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub sent: Vec<Sent>,
}

/// A prompt that went out, until its result is known.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Sent {
    pub id: MessageId,
    pub text: String,
    /// It waits in the queue there.
    #[serde(default)]
    pub queued: bool,
    /// Not sent, but taken out of the queue there, to be edited here.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken: bool,
}

pub(super) struct Unsent {
    path: PathBuf,
    /// The file is there, and could not be read or moved out of the way.
    blocked: Option<String>,
    pub threads: BTreeMap<String, Kept>,
}

impl Unsent {
    pub fn load(folder: &Path) -> Self {
        let path = folder.join("unsent.json");
        let mut unsent = Self {
            path,
            blocked: None,
            threads: BTreeMap::new(),
        };
        match read(&unsent.path) {
            Ok(threads) => unsent.threads = threads,
            // It may hold words that are nowhere else, so it stays.
            Err(error) => {
                let aside = folder.join(format!("unsent-{}.json", Uuid::new_v4()));
                eprintln!("Couldn’t read {}: {error}", unsent.path.display());
                if let Err(error) = fs::rename(&unsent.path, aside) {
                    unsent.blocked = Some(error.to_string());
                }
            }
        }
        unsent
    }

    pub fn save(&mut self) -> Result<(), String> {
        self.threads
            .retain(|_, kept| !kept.draft.trim().is_empty() || !kept.sent.is_empty());
        if let Some(why) = &self.blocked {
            return Err(format!("Couldn’t save unsent text. {why}"));
        }
        let saved = Saved {
            version: VERSION,
            threads: self.threads.clone(),
        };
        let write = || -> io::Result<()> {
            let folder = self.path.parent().unwrap_or(Path::new("/"));
            let file =
                saved_file::prepare(folder, |file| Ok(serde_json::to_writer(file, &saved)?))?;
            file.as_file().sync_all()?;
            file.persist(&self.path)?;
            Ok(())
        };
        write().map_err(|error| format!("Couldn’t save unsent text. {error}"))
    }

    /// Drops a prompt whose result is known.
    pub fn settle(&mut self, id: &MessageId) {
        for kept in self.threads.values_mut() {
            kept.sent.retain(|sent| sent.id != *id);
        }
    }
}

fn read(path: &Path) -> io::Result<BTreeMap<String, Kept>> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => return Err(error),
    };
    let saved: Saved = serde_json::from_slice(&bytes)?;
    let ids = saved.threads.keys();
    if saved.version != VERSION || ids.into_iter().any(|id| Uuid::try_parse(id).is_err()) {
        return Err(io::Error::other("written by another version of Globe"));
    }
    Ok(saved.threads)
}
