//! What changed in a thread's copy since a moment that [`keep()`] wrote down.
//!
//! Both sides are trees of files, so it doesn't matter what was staged or committed
//! in between. A live review keeps today's files in a temporary store. A completed
//! turn reads only the two trees already saved for that turn.
use super::{
    Area, Change, Kept, Stop, Target, Workspace,
    changes::between,
    command::{Store, git_saved, git_with},
    keep::{PATIENCE, keep},
    validate,
};
use std::{
    ffi::OsStr,
    fmt, fs,
    path::{Component, Path, PathBuf},
    process,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[cfg(test)]
mod tests;

/// The two sides, with everything that Git needs to read them.
pub(super) struct Since {
    source: Source,
    pub(super) then: String,
    pub(super) now: String,
}

enum Source {
    Live {
        store: Store,
        _folder: Folder,
    },
    Saved {
        target: Target,
        store: Option<Store>,
    },
}

impl Since {
    pub(super) fn target(&self) -> Option<&Target> {
        match &self.source {
            Source::Live { .. } => None,
            Source::Saved { target, .. } => Some(target),
        }
    }

    pub(super) fn check(&self, workspace: &Workspace, change: &Change) -> Result<(), String> {
        if let Some(target) = self.target()
            && (!matches!(workspace, Workspace::Worktree(here) if here == target)
                || change.area != Area::Since
                || change.kind == '?'
                || !inside(target, change))
        {
            return Err("This change doesn’t belong to this copy of the project.".into());
        }
        Ok(())
    }

    pub(super) fn git(&self, root: &Path, args: &[&OsStr], stop: &Stop) -> Result<Vec<u8>, String> {
        match &self.source {
            Source::Live { store, .. } => git_with(root, args, Some(store), stop, PATIENCE),
            Source::Saved { store, .. } => {
                git_saved(root, args, store.as_ref(), stop, PATIENCE, &self.now)
            }
        }
    }
}

impl PartialEq for Since {
    fn eq(&self, other: &Self) -> bool {
        (&self.then, &self.now, self.target()) == (&other.then, &other.now, other.target())
    }
}

impl Eq for Since {}

impl fmt::Debug for Since {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(f, "{}..{}", self.then, self.now)
    }
}

struct Folder(PathBuf);

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The part of a name that says which Globe looks at the files.
const LOOK: &str = ".look-";

/// Every file that isn't as it was then, in [`super::Area::Since`].
pub fn since(
    target: &Target,
    kept: &Kept,
    stores: &Path,
    stop: &Stop,
) -> Result<Vec<Change>, String> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let own = format!("{LOOK}{}-", process::id());
    // A Globe that crashed leaves its folder behind.
    for entry in fs::read_dir(stores).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(LOOK) && !name.starts_with(&own) {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
    let name = format!("{own}{}", NEXT.fetch_add(1, Ordering::Relaxed));
    let folder = Folder(stores.join(&name));
    let earlier = kept.open(stores, &target.project, stop)?;
    let now = keep(target, stores, &name, false, stop)?;
    let (then, before) = match earlier {
        Some((files, store)) => (files.to_owned(), Some(store)),
        None => (kept.tree(), None),
    };
    let mut store = Store::new(&target.root, &folder.0)?;
    if let Some(before) = &before {
        store.borrow_from(before);
    }
    let since = Arc::new(Since {
        source: Source::Live {
            store,
            _folder: folder,
        },
        then,
        now: now.tree(),
    });
    let (mut files, _) = between(&target.root, &since, stop)?;
    // Git ignores it by now, and it is still there.
    files.retain(|file| {
        file.kind != 'D' || fs::symlink_metadata(target.root.join(&file.path)).is_err()
    });
    Ok(files)
}

/// Compare this turn's saved trees and count changes excluded from the map.
/// A file deleted during the turn stays deleted even if it was recreated later.
pub fn during_turn(
    target: &Target,
    before: &Kept,
    after: &Kept,
    stores: &Path,
    stop: &Stop,
) -> Result<(Vec<Change>, usize), String> {
    if stop.stopped() {
        return Err("Stopped.".into());
    }
    let place = validate(target)?;
    let root = &place.root;
    let hash_len = place.head()?.len();
    let store = before.turn_store(after, root, stores)?;
    let then = before.saved_tree(root, hash_len, store.as_ref(), stop)?;
    let now = after.saved_tree(root, hash_len, store.as_ref(), stop)?;
    let since = Arc::new(Since {
        source: Source::Saved {
            target: target.clone(),
            store,
        },
        then,
        now,
    });
    between(root, &since, stop)
}

fn inside(target: &Target, file: &Change) -> bool {
    file.paths().all(|path| in_project(target, path))
}

pub(super) fn in_project(target: &Target, path: &Path) -> bool {
    path.strip_prefix(&target.tree.subdir)
        .is_ok_and(|relative| {
            !relative.as_os_str().is_empty()
                && relative
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
        })
}
