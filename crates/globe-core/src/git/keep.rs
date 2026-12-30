//! Keeps how a thread's copy was before a prompt, so that the user can go back to
//! it in a new thread.
//!
//! The files go into a store of Git objects that is Globe's own, one for each
//! thread. The project's repository lends what it has already, and nothing is
//! written there: nobody finds traces of this in its log, and `git gc` neither
//! deletes what is kept nor trips over it.
use super::{
    Stop, Target, Worktree,
    command::{Store, git_with, saved, stoppable, text},
    worktree::{Place, create_at, remove_new, tip, validate},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    fs,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(super) mod scope;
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
    #[serde(flatten)]
    pub(super) primary: Image,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) repositories: BTreeMap<String, Image>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Image {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) identity: Option<scope::Identity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) subfolder: Option<(u64, u64)>,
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
    let store = &store_folder(stores, name)?;
    let nested = scope::discover(target, stop)?;
    if stored(&store.join("objects")) > MOST_STORED {
        if !before {
            return Err("What Globe keeps of this thread is full.".into());
        }
        fs::remove_dir_all(store).map_err(|e| e.to_string())?;
    }
    let primary = capture(target, store, name, stop, until, &nested)?;
    let mut repositories = BTreeMap::new();
    for (relative, child) in &nested {
        let image = capture(child, store, name, stop, until, &BTreeMap::new())?;
        repositories.insert(relative.clone(), image);
    }
    if !nested.is_empty() && scope::discover(target, stop)? != nested {
        return Err(scope::CHANGED.into());
    }
    Ok(Kept {
        primary,
        repositories,
    })
}

impl Place {
    pub(super) fn subfolder_id(&self) -> Result<Option<(u64, u64)>, String> {
        if self.cwd == self.root {
            return Ok(None);
        }
        let info = self.cwd.symlink_metadata().map_err(|_| scope::CHANGED)?;
        if !info.is_dir() {
            return Err(scope::CHANGED.into());
        }
        Ok(Some((info.dev(), info.ino())))
    }
}

fn capture(
    target: &Target,
    store: &Path,
    name: &str,
    stop: &Stop,
    until: Instant,
    nested: &BTreeMap<String, Target>,
) -> Result<Image, String> {
    let place = validate(target).map_err(|why| why.to_string())?;
    let subfolder = place.subfolder_id()?;
    let (root, head) = (&place.root, place.head()?);
    let command = |args: &[&OsStr], store: Option<&Store>| -> Result<Vec<u8>, String> {
        let left = until.saturating_duration_since(Instant::now());
        git_with(root, args, store, stop, left).map_err(|why| {
            let late = !stop.stopped() && Instant::now() >= until;
            if late { TOO_SLOW.into() } else { why }
        })
    };
    let run = |args: &[&str], store: Option<&Store>| {
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        command(&args, store)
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
    let names = changed
        .split(|b| *b == 0)
        .filter(|bytes| !bytes.is_empty() && !scope::child(nested, target, bytes))
        .collect::<BTreeSet<_>>();
    small_enough(root, &names)?;
    let index = root.join(text(
        root,
        &["rev-parse", "--git-path", "index"].map(OsStr::new),
    )?);
    let identity = scope::Identity::read(target, &index, place.branch.clone())?;
    let own = Store::new(root, store)?.with_index(&index)?;
    if !names.is_empty() {
        if nested.is_empty() {
            run(&["add", "--all", "--", "."], Some(&own))?;
        } else {
            let mut args = ["add", "--all", "--"].map(OsStr::new).to_vec();
            args.extend(names.into_iter().map(OsStr::from_bytes));
            command(&args, Some(&own))?;
        }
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
    let now = validate(target)?;
    if now.head()? != head
        || now.subfolder_id()? != subfolder
        || scope::Identity::read(target, &index, now.branch)? != identity
    {
        return Err(scope::CHANGED.into());
    }
    Ok(Image {
        identity: Some(identity),
        subfolder,
        store: name.to_owned(),
        head,
        all: Some(files.clone()),
        files: (files != committed).then_some(files),
    })
}

fn small_enough(root: &Path, names: &BTreeSet<&[u8]>) -> Result<(), String> {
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

fn object_id(name: &str) -> bool {
    matches!(name.len(), 40 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Keep both new and existing snapshot stores below the selected folder.
/// A missing directory can be created on a write, never on a read.
fn store_folder(stores: &Path, name: &str) -> Result<PathBuf, String> {
    if Path::new(name).file_name() != Some(OsStr::new(name)) {
        return Err(GONE.into());
    }
    let folder = stores.join(name);
    for path in [stores, &folder, &folder.join("objects")] {
        match path.symlink_metadata() {
            Ok(info) if info.is_dir() => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            _ => return Err(GONE.into()),
        }
    }
    Ok(folder)
}

/// The store that has these files, if it still does.
fn store_with(
    files: &str,
    kept: &Image,
    stores: &Path,
    project: &Path,
    stop: &Stop,
) -> Result<Store, String> {
    let store = &store_folder(stores, &kept.store)?;
    if !object_id(files) || !store.join("objects").is_dir() {
        return Err(GONE.into());
    }
    let own = Store::open(project, store)?;
    verify_tree(project, files, Some(&own), stop)?;
    Ok(own)
}

fn verify_tree(
    project: &Path,
    tree: &str,
    store: Option<&Store>,
    stop: &Stop,
) -> Result<(), String> {
    let known = ["cat-file", "-t", tree].map(OsStr::new);
    let mut probe = saved(project, &known, store);
    match stoppable(&mut probe, "Git", PATIENCE, stop) {
        Ok(found) if found.status.success() && found.stdout == b"tree\n" => Ok(()),
        _ if stop.stopped() => Err("Stopped.".into()),
        _ => Err(GONE.into()),
    }
}

impl Image {
    pub(super) fn clean_tree(&self) -> Result<&str, String> {
        self.all
            .as_deref()
            .filter(|tree| self.files.is_none() && object_id(tree) && object_id(&self.head))
            .ok_or_else(|| "A checkpoint has uncommitted or unverifiable files.".into())
    }

    /// A saved comparison must never follow a moving name such as HEAD from a
    /// damaged record. Older records name a clean tree by its commit alone.
    pub(super) fn saved_tree(&self) -> Result<String, String> {
        let id = self.files.as_ref().or(self.all.as_ref());
        if !object_id(&self.head)
            || id.is_some_and(|tree| tree.len() != self.head.len() || !object_id(tree))
            || self
                .files
                .as_ref()
                .zip(self.all.as_ref())
                .is_some_and(|(files, all)| files != all)
        {
            return Err("The saved Git snapshot is damaged.".into());
        }
        Ok(id
            .cloned()
            .unwrap_or_else(|| format!("{}^{{tree}}", self.head)))
    }

    pub(super) fn snapshot(
        &self,
        stores: &Path,
        root: &Path,
        hash_len: usize,
        stop: &Stop,
    ) -> Result<(String, Option<Store>), String> {
        if self.head.len() != hash_len {
            return Err("The saved Git snapshot is damaged.".into());
        }
        let tree = self.saved_tree()?;
        let store = self.open(stores, root, stop)?.map(|(_, store)| store);
        if store.is_none() {
            verify_tree(root, &tree, None, stop)?;
        }
        Ok((tree, store))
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

impl Kept {
    /// A fork can still refer to a parent thread's saved files.
    pub fn belongs_to(&self, thread: &str) -> bool {
        self.primary.store == thread
            && Path::new(thread).file_name() == Some(OsStr::new(thread))
            && self
                .repositories
                .values()
                .all(|image| image.store == thread)
    }

    pub(super) fn same_store(&self, other: &Self) -> bool {
        self.belongs_to(&other.primary.store) && other.belongs_to(&self.primary.store)
    }

    pub fn single_repository(&self) -> Result<(), String> {
        if self.repositories.is_empty() {
            Ok(())
        } else {
            Err(
                "This checkpoint spans several repositories. A single checkout cannot recreate it."
                    .into(),
            )
        }
    }

    pub fn can_come_back(&self, target: &Target) -> bool {
        self.repositories.is_empty()
            && self.primary.files.is_some()
            && tip(&target.project, &target.tree.branch)
                .is_ok_and(|at| at.as_ref() == Some(&self.primary.head))
    }

    pub fn same_files(&self, other: &Self) -> bool {
        let same = |a: &Image, b: &Image| match (&a.all, &b.all) {
            (Some(left), Some(right)) => left == right,
            _ => a == b,
        };
        same(&self.primary, &other.primary)
            && self.repositories.len() == other.repositories.len()
            && self.repositories.iter().all(|(name, image)| {
                other
                    .repositories
                    .get(name)
                    .is_some_and(|other| same(image, other))
            })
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
    kept.single_repository()?;
    let kept = &kept.primary;
    kept.saved_tree()?;
    let known = ["cat-file", "-t", &kept.head].map(OsStr::new);
    let mut probe = saved(&old.project, &known, None);
    let found = stoppable(&mut probe, "Git", PATIENCE, stop)?;
    if !found.status.success() || found.stdout != b"commit\n" {
        return Err(GONE.into());
    }
    let Some(files) = &kept.files else {
        return create_at(old, root, branch, &kept.head, stop, None);
    };
    let own = store_with(files, kept, stores, &old.project, stop)?;
    create_at(old, root, branch, &kept.head, stop, Some((files, &own)))
}

/// Takes back what [`create_from`] made or was making, because no thread came of it.
pub fn remove_unused(project: &Path, root: &Path, branch: &str, kept: &Kept) {
    remove_new(project, root, branch, &kept.primary.head);
}
