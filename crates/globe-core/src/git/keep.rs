//! Keeps how a thread's copy was before a prompt, so that the user can go back to
//! it in a new thread.
//!
//! The files go into a store of Git objects that is Globe's own, one for each
//! thread. The project's repository lends what it has already, and nothing is
//! written there: nobody finds traces of this in its log, and `git gc` neither
//! deletes what is kept nor trips over it.
use super::{
    Stop, Target, Worktree,
    command::{Store, git_saved, git_with, text},
    worktree::{create_at, remove_new, tip, validate},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    path::Path,
    time::{Duration, Instant},
};

#[cfg(test)]
mod tests;

/// What changed can be anything that the agent downloaded or built. More than this
/// isn't kept, because each prompt would wait for it.
const MOST_BYTES: u64 = 64 * 1024 * 1024;
const MOST_FILES: usize = 5_000;
/// All steps together. A prompt waits for them.
pub(super) const PATIENCE: Duration = Duration::from_secs(10);
/// Why nothing was kept in that time. The next prompt would wait as long.
pub const TOO_SLOW: &str = "It took too long.";
const NESTED: &str = "Another Git repository is in the copy.";
/// A store that has grown to this size starts again, without what it had.
const MOST_STORED: u64 = 1024 * 1024 * 1024;

/// How a copy was: the commit it was on, and the tree of its files if anything
/// wasn't committed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    /// The name of the store. A thread that goes on from another one has prompts whose
    /// files are in the store of that one.
    store: String,
    pub(super) head: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    files: Option<String>,
    /// The tree of every file, committed or not. An older build didn't note it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    all: Option<String>,
}

/// Writes down every file that Git would commit, in the folder `name` of `stores`. It
/// changes no file, nothing about what is staged and nothing in the repository. An
/// error is the reason why nothing was kept, for a menu. A store that is full starts over
/// only `before` a prompt, because what it has is all there is to go back to.
pub fn keep(
    target: &Target,
    stores: &Path,
    name: &str,
    before: bool,
    stop: &Stop,
) -> Result<Kept, String> {
    let until = Instant::now() + PATIENCE;
    let store = &stores.join(name);
    let place = validate(target).map_err(|why| why.to_string())?;
    let (root, head) = (&place.root, place.head()?);
    let run = |args: &[&str], store: Option<&Store>| -> Result<Vec<u8>, String> {
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        let left = until.saturating_duration_since(Instant::now());
        git_with(root, &args, store, stop, left).map_err(|why| {
            let late = !stop.stopped() && Instant::now() >= until;
            if late { TOO_SLOW.into() } else { why }
        })
    };
    // Git would leave out what is outside of the part that is checked out.
    let sparse = ["config", "--type=bool", "--get", "core.sparseCheckout"];
    if run(&sparse, None).is_ok_and(|set| set.starts_with(b"true")) {
        return Err("Only a part of the project is checked out.".into());
    }
    let line = |bytes: Vec<u8>| String::from_utf8_lossy(&bytes).trim_end().to_owned();
    let changed = [
        "ls-files",
        "--modified",
        "--others",
        "--exclude-standard",
        "-z",
    ];
    let changed = run(&changed, None)?;
    small_enough(root, &changed)?;
    if stored(&store.join("objects")) > MOST_STORED {
        if !before {
            return Err("What Globe keeps of this thread is full.".into());
        }
        fs::remove_dir_all(store).map_err(|e| e.to_string())?;
    }
    let index = root.join(text(
        root,
        &["rev-parse", "--git-path", "index"].map(OsStr::new),
    )?);
    let own = Store::new(root, store)?.with_index(&index)?;
    if !changed.is_empty() {
        run(&["add", "--all", "--", "."], Some(&own))?;
    }
    let files = line(run(&["write-tree"], Some(&own))?);
    let committed = line(run(&["rev-parse", &format!("{head}^{{tree}}")], None)?);
    // A repository in this one is only a number in the tree. What was done there would
    // be missing without a word.
    let nested = |changes: Vec<u8>, side: usize| {
        let mut entries = changes
            .split(|b| *b == 0)
            .filter(|entry| entry.starts_with(b":"));
        entries.any(|entry| entry[1..].split(|b| *b == b' ').nth(side) == Some(b"160000"))
    };
    let between = [
        "diff-tree",
        "-r",
        "--raw",
        "-z",
        "--no-renames",
        &committed,
        &files,
    ];
    let own_changes = ["diff-files", "--raw", "-z", "--ignore-submodules=none"];
    if files != committed && nested(run(&between, Some(&own))?, 1)
        || root.join(".gitmodules").exists() && nested(run(&own_changes, None)?, 0)
    {
        return Err(NESTED.into());
    }
    Ok(Kept {
        store: name.to_owned(),
        head,
        all: Some(files.clone()),
        files: (files != committed).then_some(files),
    })
}

fn small_enough(root: &Path, names: &[u8]) -> Result<(), String> {
    let names = names.split(|b| *b == 0).filter(|name| !name.is_empty());
    let names: BTreeSet<_> = names.collect();
    // Git would write down a repository in the copy as nothing but a number.
    if names.iter().any(|name| name.ends_with(b"/")) {
        return Err(NESTED.into());
    }
    let size = |name: &&[u8]| {
        let path = root.join(OsStr::from_bytes(name));
        path.symlink_metadata().map_or(0, |file| file.len())
    };
    if names.len() > MOST_FILES || names.iter().map(size).sum::<u64>() > MOST_BYTES {
        return Err("Too much was new or changed.".into());
    }
    Ok(())
}

/// The bytes in a folder of Git objects, which are two folders deep.
fn stored(objects: &Path) -> u64 {
    let list = |folder: &Path| fs::read_dir(folder).into_iter().flatten().flatten();
    list(objects)
        .flat_map(|folder| list(&folder.path()).collect::<Vec<_>>())
        .filter_map(|file| file.metadata().ok())
        .map(|file| file.len())
        .sum()
}

const GONE: &str = "Git no longer has the files as they were then.";

/// The store that has these files, if it still does.
fn store_with(
    files: &str,
    kept: &Kept,
    stores: &Path,
    project: &Path,
    stop: &Stop,
) -> Result<Store, String> {
    // It is read from a file, and must not lead out of the folder.
    let plain = Path::new(&kept.store).file_name() == Some(OsStr::new(&kept.store));
    let store = &stores.join(plain.then_some(&kept.store).ok_or(GONE)?);
    let own = Store::new(project, store)?;
    let known = ["cat-file", "-e", files].map(OsStr::new);
    git_with(project, &known, Some(&own), stop, PATIENCE).map_err(|_| GONE)?;
    Ok(own)
}

impl Kept {
    /// A turn in a fork can still name the parent thread's store.
    pub fn belongs_to(&self, thread: &str) -> bool {
        self.store == thread && Path::new(thread).file_name() == Some(OsStr::new(thread))
    }

    /// Both snapshots must belong to the same store. Clean trees already live in Git.
    pub(super) fn turn_store(
        &self,
        after: &Self,
        root: &Path,
        stores: &Path,
    ) -> Result<Option<Store>, String> {
        if !self.belongs_to(&after.store) {
            return Err("These saved files don’t belong to the same thread.".into());
        }
        if self.files.is_none() && after.files.is_none() {
            return Ok(None);
        }
        let folder = stores.join(&self.store);
        for path in [stores, &folder, &folder.join("objects")] {
            if !path.symlink_metadata().is_ok_and(|meta| meta.is_dir()) {
                return Err(GONE.into());
            }
        }
        Store::open(root, &folder).map(Some)
    }

    /// Only full object IDs from this repository's hash format may reach Git. A
    /// damaged snapshot that says HEAD would otherwise follow later commits.
    pub(super) fn saved_tree(
        &self,
        root: &Path,
        hash_len: usize,
        store: Option<&Store>,
        stop: &Stop,
    ) -> Result<String, String> {
        let valid = |id: &str| id.len() == hash_len && id.bytes().all(|b| b.is_ascii_hexdigit());
        let tree = self.files.as_ref().or(self.all.as_ref());
        if !valid(&self.head)
            || tree.is_some_and(|id| !valid(id))
            || self
                .files
                .as_ref()
                .zip(self.all.as_ref())
                .is_some_and(|(files, all)| files != all)
        {
            return Err("The saved Git snapshot is damaged.".into());
        }
        // An older build only recorded the commit for a clean copy.
        let tree = tree.cloned().unwrap_or_else(|| self.tree());
        let args = ["cat-file", "-t", &tree].map(OsStr::new);
        match git_saved(root, &args, store, stop, PATIENCE, &tree) {
            Ok(kind) if kind == b"tree\n" => Ok(tree),
            _ if stop.stopped() => Err("Stopped.".into()),
            _ => Err(GONE.into()),
        }
    }

    /// Whether something wasn't committed then, and a new folder for the thread would have
    /// it again. Once the branch went on, it is older than what was done since.
    pub fn can_come_back(&self, target: &Target) -> bool {
        let at = tip(&target.project, &target.tree.branch);
        self.files.is_some() && at.is_ok_and(|at| at.as_ref() == Some(&self.head))
    }

    /// Whether every file was the same. Another commit can hold the same files.
    pub fn same_files(&self, other: &Self) -> bool {
        match (&self.all, &other.all) {
            (Some(files), Some(others)) => files == others,
            _ => self == other,
        }
    }

    /// Every file as it was, by a name that Git knows.
    pub(super) fn tree(&self) -> String {
        let committed = || format!("{}^{{tree}}", self.head);
        self.files.clone().unwrap_or_else(committed)
    }

    /// The files that weren't committed then, with the store that has them. Nothing if
    /// everything was committed.
    pub(super) fn open(
        &self,
        stores: &Path,
        project: &Path,
        stop: &Stop,
    ) -> Result<Option<(&str, Store)>, String> {
        let Some(files) = &self.files else {
            return Ok(None);
        };
        let own = store_with(files, self, stores, project, stop)?;
        Ok(Some((files, own)))
    }
}

/// Makes the folder of a new thread as the copy of `old` was then, on a new branch.
/// What wasn't committed is there again and still isn't. If this fails, nothing of it
/// is left.
pub fn create_from(
    old: &Target,
    kept: &Kept,
    stores: &Path,
    root: &Path,
    branch: &str,
    stop: &Stop,
) -> Result<Worktree, String> {
    let gone = GONE;
    let commit = format!("{}^{{commit}}", kept.head);
    let known = ["cat-file", "-e", &commit].map(OsStr::new);
    text(&old.project, &known).map_err(|_| gone)?;
    let Some(files) = &kept.files else {
        return create_at(old, root, branch, &kept.head, stop, None);
    };
    let own = store_with(files, kept, stores, &old.project, stop)?;
    create_at(old, root, branch, &kept.head, stop, Some((files, &own)))
}

/// Takes back what [`create_from`] made or was making, because no thread came of it.
pub fn remove_unused(project: &Path, root: &Path, branch: &str, kept: &Kept) {
    remove_new(project, root, branch, &kept.head);
}
