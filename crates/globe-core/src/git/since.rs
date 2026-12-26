//! What changed in a thread's copy since a moment that [`keep()`] wrote down.
//!
//! Both sides are trees of files, so it doesn't matter what was staged or committed
//! in between. How the files are now goes into a store of its own, which goes away with
//! the last [`Change`] that needs it, and nothing is written in the project.
use super::{
    Change, Kept, Stop, Target,
    changes::between,
    command::{Store, git_with},
    keep::{PATIENCE, keep},
};
use std::{
    ffi::OsStr,
    fmt, fs,
    path::{Path, PathBuf},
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
    store: Store,
    pub(super) then: String,
    pub(super) now: String,
    _folder: Folder,
}

impl Since {
    pub(super) fn git(&self, root: &Path, args: &[&OsStr]) -> Result<Vec<u8>, String> {
        git_with(root, args, Some(&self.store), &Stop::default(), PATIENCE)
    }
}

impl PartialEq for Since {
    fn eq(&self, other: &Self) -> bool {
        (&self.then, &self.now) == (&other.then, &other.now)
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
        store,
        then,
        now: now.tree(),
        _folder: folder,
    });
    let mut files = between(&target.root, &since)?;
    // Git ignores it by now, and it is still there.
    files.retain(|file| {
        file.kind != 'D' || fs::symlink_metadata(target.root.join(&file.path)).is_err()
    });
    Ok(files)
}
