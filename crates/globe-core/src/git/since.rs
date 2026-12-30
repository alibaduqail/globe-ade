//! What changed in a thread's copy since a moment that [`keep()`] wrote down.
//!
//! Both sides are trees of files, so it doesn't matter what was staged or committed
//! in between. A live review keeps today's files in a temporary store. A completed
//! turn reads only the two trees already saved for that turn.
use super::{
    Area, Change, Kept, Place, Stop, Target, Workspace,
    changes::between,
    command::{Store, saved_diff, stoppable, succeeded},
    keep::{PATIENCE, keep, scope},
    validate,
};
use crate::process::{Leftovers, Limit, capture};
use std::{
    collections::BTreeMap,
    ffi::{OsStr, OsString},
    fmt, fs,
    path::{Component, Path, PathBuf},
    process::{self, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[cfg(test)]
mod tests;

/// The two sides, with everything that Git needs to read them.
pub(super) struct Since {
    store: Option<Store>,
    pub(super) then: String,
    pub(super) now: String,
    source: Source,
    outer: PathBuf,
    pub(super) prefix: PathBuf,
    target: Target,
    identity: Option<scope::Identity>,
}

// A live review owns a temporary store. A saved review stays bound to the
// original workspace even when one entry comes from a nested checkout.
#[derive(Clone)]
enum Source {
    Live { _folder: Arc<Folder> },
    Saved(Arc<Target>),
}

impl Since {
    fn owner(&self) -> Option<&Target> {
        match &self.source {
            Source::Saved(owner) => Some(owner),
            Source::Live { .. } => None,
        }
    }

    pub(super) fn saved_target(&self) -> Option<&Target> {
        self.owner().map(|_| &self.target)
    }

    pub(super) fn check(&self, workspace: &Workspace, change: &Change) -> Result<(), String> {
        let Some(outer) = self.owner() else {
            return Ok(());
        };
        if !matches!(workspace, Workspace::Worktree(here) if here == outer)
            || change.area != Area::Since
            || change.kind == '?'
            || !change.paths().all(|path| {
                path.strip_prefix(&self.prefix)
                    .is_ok_and(|relative| in_project(&self.target, relative))
            })
        {
            return Err("This change doesn’t belong to this copy of the project.".into());
        }
        Ok(())
    }

    pub(super) fn git(&self, root: &Path, args: &[&OsStr], stop: &Stop) -> Result<Vec<u8>, String> {
        if self.outer != root {
            return Err(scope::CHANGED.into());
        }
        verify(&self.target, self.identity.as_ref())?;
        let mut cmd = saved_diff(&self.target.root, args, self.store.as_ref(), &self.now);
        let output = stoppable(&mut cmd, "Git", PATIENCE, stop)?;
        succeeded(output, args)
    }
}

impl PartialEq for Since {
    fn eq(&self, other: &Self) -> bool {
        self.then == other.then
            && self.now == other.now
            && self.target == other.target
            && self.identity == other.identity
            && self.owner() == other.owner()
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
    let now = keep(target, stores, &name, false, stop)?;
    let (mut files, _) = compare(
        target,
        kept,
        &now,
        stores,
        stop,
        Source::Live {
            _folder: Arc::new(folder),
        },
    )?;
    // Git ignores it by now, and it is still there.
    files.retain(|file| {
        file.kind != 'D' || fs::symlink_metadata(target.root.join(&file.path)).is_err()
    });
    Ok(files)
}

/// Compares the two snapshots of one turn. In particular, a file deleted then
/// stays deleted in this comparison even if it has since been recreated.
/// The count is the number of hidden links, gitlinks and cross-project moves.
pub fn during_turn(
    target: &Target,
    before: &Kept,
    after: &Kept,
    stores: &Path,
    stop: &Stop,
) -> Result<(Vec<Change>, usize), String> {
    if !before.same_store(after) {
        return Err("These saved files don’t belong to the same thread.".into());
    }
    compare(
        target,
        before,
        after,
        stores,
        stop,
        Source::Saved(Arc::new(target.clone())),
    )
}

fn compare(
    target: &Target,
    before: &Kept,
    after: &Kept,
    stores: &Path,
    stop: &Stop,
    source: Source,
) -> Result<(Vec<Change>, usize), String> {
    let mut files = Vec::new();
    let mut omitted = 0;
    let scopes = snapshots(target, before, after, stores, stop, source)?;
    for comparison in scopes.into_values() {
        let comparison = Arc::new(comparison);
        let (mut changes, hidden) = between(&comparison.outer, &comparison, stop)?;
        omitted += hidden;
        if !comparison.prefix.as_os_str().is_empty() {
            for change in &mut changes {
                change.path = comparison.prefix.join(&change.path);
                change.from = change.from.take().map(|p| comparison.prefix.join(p));
            }
        }
        files.extend(changes);
    }
    Ok((files, omitted))
}

fn verify(target: &Target, identity: Option<&scope::Identity>) -> Result<Place, String> {
    let place = validate(target)?;
    if let Some(identity) = identity {
        let index = super::rewind::index_path(&place.root)?;
        if scope::Identity::read(target, &index, place.branch.clone())? != *identity {
            return Err(scope::CHANGED.into());
        }
    }
    Ok(place)
}

fn snapshots(
    target: &Target,
    before: &Kept,
    after: &Kept,
    stores: &Path,
    stop: &Stop,
    source: Source,
) -> Result<BTreeMap<String, Since>, String> {
    if stop.stopped() {
        return Err("Stopped.".into());
    }
    let outer = validate(target)?.root;
    // A temporary live image has an identity even when the older checkpoint
    // predates them. Only the read-only, single-repository view can bridge this.
    let pairs = if matches!(source, Source::Live { .. })
        && before.primary.identity.is_none()
        && before.primary.subfolder.is_none()
        && before.repositories.is_empty()
        && after.repositories.is_empty()
    {
        vec![scope::Pair {
            target: target.clone(),
            before: &before.primary,
            after: &after.primary,
            prefix: String::new(),
        }]
    } else {
        before.pairs(after, target, stop)?
    };
    let mut comparisons = BTreeMap::new();
    for scope::Pair {
        target: ref repo,
        before,
        after,
        prefix: name,
    } in pairs
    {
        let identity = before.identity.as_ref().or(after.identity.as_ref());
        let place = verify(repo, identity)?;
        let root = &place.root;
        let hash_len = place.head()?.len();
        let (then, first) = before.snapshot(stores, root, hash_len, stop)?;
        let (now, second) = after.snapshot(stores, root, hash_len, stop)?;
        let store = match (first, second) {
            (Some(mut first), Some(second)) => {
                first.borrow_from(&second);
                Some(first)
            }
            (first, second) => first.or(second),
        };
        let comparison = Since {
            store,
            then,
            now,
            source: source.clone(),
            outer: outer.clone(),
            prefix: if name.is_empty() {
                PathBuf::new()
            } else {
                target.tree.subdir.join(&name)
            },
            target: repo.clone(),
            identity: identity.cloned(),
        };
        comparisons.insert(name, comparison);
    }
    Ok(comparisons)
}

/// A unified patch between saved trees, limited to this project's part of
/// the checkout. Ask for one byte past the display limit to detect truncation.
pub fn turn_patch(
    target: &Target,
    before: &Kept,
    after: &Kept,
    stores: &Path,
    ignore_whitespace: bool,
    max_bytes: usize,
    stop: &Stop,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let comparisons = snapshots(
        target,
        before,
        after,
        stores,
        stop,
        Source::Saved(Arc::new(target.clone())),
    )?;
    let mut patches = BTreeMap::new();
    let mut left = max_bytes;
    for (name, comparison) in comparisons {
        let bytes = patch(&comparison, ignore_whitespace, left, stop)?;
        left = left.saturating_sub(bytes.len());
        patches.insert(name, bytes);
        if left == 0 {
            break;
        }
    }
    Ok(patches)
}

fn patch(
    comparison: &Since,
    ignore_whitespace: bool,
    max_bytes: usize,
    stop: &Stop,
) -> Result<Vec<u8>, String> {
    let target = &comparison.target;
    let root = validate(target)?.root;
    let args = [
        "diff",
        "--patch",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-renames",
        "--submodule=short",
        "--src-prefix=a/",
        "--dst-prefix=b/",
    ]
    .map(OsStr::new);
    let mut cmd = saved_diff(&root, &args, comparison.store.as_ref(), &comparison.now);
    if ignore_whitespace {
        cmd.arg("--ignore-all-space");
    }
    // validate() may fall back to the checkout root when the folder has
    // since been deleted. The saved comparison still belongs to that folder.
    let subdir = &target.tree.subdir;
    if subdir.as_os_str().is_empty() {
        cmd.arg("--no-relative");
    } else {
        let mut relative = OsString::from("--relative=");
        relative.push(subdir);
        cmd.arg(relative);
    }
    cmd.arg("--end-of-options")
        .arg(&comparison.then)
        .arg(&comparison.now)
        .arg("--");
    if !subdir.as_os_str().is_empty() {
        cmd.arg(subdir.join(""));
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = capture(
        &mut cmd,
        PATIENCE,
        Limit::Prefix(max_bytes),
        Leftovers::Stop,
        |_| stop.stopped(),
    )
    .map_err(|e| e.to_string())?;
    // Reaching the limit closes the pipe, which can terminate Git.
    if stop.stopped()
        || (!output.status.success() && output.stdout.len() < max_bytes)
        || validate(target)?.root != root
    {
        return Err("The saved comparison is unavailable.".into());
    }
    verify(target, comparison.identity.as_ref())?;
    Ok(output.stdout)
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
