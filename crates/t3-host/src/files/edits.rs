//! A conditional save is bound to the open file that this peer read. Even
//! identical text on a different branch is not authority to write there.
use super::{Checkout, MAX_BYTES, active, relative, same, select, worktree};
use crate::Fault;
use globe_core::workspace_files::revision;
use globe_core::{
    git::Stop,
    workspace_files::edit::{self, Saved, Snapshot},
};
use globe_engine::engine::{Engine, Space};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

/// Limit the number of retained source files and directory descriptors.
/// A server connection can be much longer lived than its editor.
const OPEN: usize = 4;

#[derive(Clone, Default)]
pub(crate) struct Edits(Arc<Mutex<VecDeque<Opened>>>);

struct Opened {
    cwd: String,
    path: PathBuf,
    version: Snapshot,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Write {
    cwd: String,
    relative_path: String,
    contents: String,
    if_revisions: Vec<String>,
}

impl Edits {
    pub(super) fn remember(&self, cwd: &str, path: &Path, version: Option<Snapshot>) {
        let mut files = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        files.retain(|opened| opened.cwd != cwd || opened.path != path);
        if let Some(version) = version {
            files.push_front(Opened {
                cwd: cwd.to_owned(),
                path: path.to_owned(),
                version,
            });
            files.truncate(OPEN);
        }
    }

    fn opened(&self, cwd: &str, path: &Path) -> Option<Snapshot> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|opened| opened.cwd == cwd && opened.path == path)
            .map(|opened| opened.version.clone())
    }

    pub(crate) fn save(
        &self,
        engine: &Engine,
        space: &Space,
        payload: Value,
        stop: &Stop,
    ) -> Result<Value, Fault> {
        active(stop)?;
        let Write {
            cwd,
            relative_path,
            contents,
            if_revisions,
        } = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
        if !relative(&relative_path)
            || contents.len() as u64 > MAX_BYTES
            || !(1..=8).contains(&if_revisions.len())
            || if_revisions.iter().any(|revision| revision.len() > 80)
        {
            return Err(Fault::Invalid);
        }
        let path = Path::new(&relative_path);
        let original = self.opened(&cwd, path).ok_or(Fault::Stale)?;
        let (workspace, owner) = select(engine, space, &cwd, stop)?;
        let checkout = Checkout::open(&workspace, stop)?;
        let names = [path.to_owned()];
        let files = checkout.index(&names, stop)?;
        if !files.files.contains(&names[0])
            || files.links.contains(&names[0])
            || files.repositories.contains(&names[0])
        {
            return Err(Fault::Stale);
        }

        // Coordinate peer saves even across two listeners. Only the worker
        // takes this lock. A peer never waits on an editor holding the file.
        let (guard, before) = checkout.regular(path)?;
        guard.try_lock().map_err(|_| Fault::Busy)?;
        let disk = edit::read(&workspace, &checkout.folder, path).map_err(|_| Fault::Stale)?;
        if !original.same_target(&disk) || disk.raw().len() as u64 > MAX_BYTES {
            return Err(Fault::Stale);
        }
        let available = || {
            !stop.stopped()
                && engine.spaces().contains(space)
                && owner
                    .as_ref()
                    .is_none_or(|thread| worktree(thread, space, &cwd).as_ref() == Some(&workspace))
        };
        let current = || {
            available()
                && checkout
                    .regular(path)
                    .is_ok_and(|(_, now)| same(&before, &now))
        };
        checkout.verify(&workspace, stop)?;
        if !current() || checkout.index(&names, stop)? != files {
            return Err(Fault::Stale);
        }
        let saved = if disk.raw() == contents {
            // Also handles a save whose acknowledgement never arrived.
            disk
        } else {
            if original != disk || !if_revisions.contains(&revision(disk.raw())) {
                return Err(Fault::Stale);
            }
            let plain = contents
                .strip_prefix('\u{feff}')
                .unwrap_or(&contents)
                .replace("\r\n", "\n");
            if disk.encoded(&plain).map_err(|_| Fault::Invalid)? != contents {
                return Err(Fault::Invalid);
            }
            match disk.save(&plain, current).map_err(|_| Fault::Unknown)? {
                Saved::Changed(_) => return Err(Fault::Stale),
                Saved::Written(now) => now,
            }
        };
        if !available() || saved.raw() != contents {
            return Err(Fault::Unknown);
        }
        self.remember(&cwd, path, Some(saved));
        Ok(json!({"relativePath":relative_path}))
    }
}
