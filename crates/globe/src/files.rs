//! The one list of a project's files. Files, `@`, the command bar and the
//! project graph all read it, so a file is in all of them or in none.
mod folder;
pub(crate) mod preview;
#[cfg(test)]
mod tests;
mod walk;

use crate::search::{self, Key};
pub(crate) use folder::{Edited, Folder, Follow, Need};
use globe_core::git;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

/// The most files a list holds. Searching this many still takes milliseconds.
pub(crate) const MAX_FILES: usize = 100_000;
/// Beyond this many new names, listing the whole folder again costs less.
const MAX_LOOKUPS: usize = 100;

/// The files of one folder. Every path is relative to it.
#[derive(Default)]
pub(crate) struct Listing {
    /// Files and links, sorted.
    pub paths: Vec<PathBuf>,
    /// Where each link leads. Globe names links and doesn't follow them.
    pub links: BTreeMap<PathBuf, PathBuf>,
    /// Whether the folder has more files than are listed.
    limited: bool,
    /// Whether Git made the list. Only then do names with a dot belong in it.
    git: bool,
    /// Ignored files and folders. Nothing that happens there changes the list.
    skipped: HashSet<PathBuf>,
    /// Repositories inside this one, which Git lists separately.
    repositories: Vec<PathBuf>,
    keys: OnceLock<Vec<[Key; 2]>>,
}

/// What a change on disk means for a list.
#[derive(Debug, PartialEq, Eq)]
enum Touch {
    Nothing,
    /// A listed file, which may only have new contents.
    File,
    /// Something new or renamed. Look at this path and what is below it.
    Below(PathBuf),
    Everything,
}

impl PartialEq for Listing {
    /// Whether both show the same.
    fn eq(&self, other: &Self) -> bool {
        self.limited == other.limited && self.links == other.links && self.paths == other.paths
    }
}

impl Listing {
    /// Lists everything. Slow in a large folder, so call it in the background.
    pub fn of(root: &Path) -> Result<Self, String> {
        open(root)?;
        if in_git(root)
            && let Ok(listing) = Self::from_git(root, &[], 0)
        {
            return Ok(listing.finish(MAX_FILES));
        }
        walk::walk(root, &[PathBuf::new()], MAX_FILES)
    }

    /// What Git's index holds, which is most of the list and takes no time.
    fn indexed(root: &Path) -> Option<Self> {
        open(root).ok()?;
        let tracked = in_git(root).then(|| git::tracked(root, &[]).ok())??;
        let mut listing = Self {
            git: true,
            ..Self::default()
        };
        listing.paths = tracked.files;
        Some(listing.finish(MAX_FILES))
    }

    fn from_git(root: &Path, within: &[PathBuf], depth: usize) -> Result<Self, String> {
        let tracked = git::tracked(root, within)?;
        let rest = git::untracked(root, within)?;
        let gone: HashSet<_> = rest.gone.into_iter().collect();
        let mut listing = Self {
            git: true,
            skipped: rest.ignored.into_iter().collect(),
            repositories: tracked.repositories,
            ..Self::default()
        };
        let indexed = tracked.files.into_iter().filter(|p| !gone.contains(p));
        listing.paths.extend(indexed);
        let mut links = tracked.links;
        let mut output = HashMap::new();
        for path in rest.new {
            // Nobody wrote an ignore file yet, and `npm install` has run.
            if let Some(folder) = walk::output_above(root, &path, &mut output) {
                listing.skipped.insert(folder);
                continue;
            }
            match fs::symlink_metadata(root.join(&path)).map(|file| file.file_type()) {
                Ok(kind) if kind.is_dir() => listing.repositories.push(path),
                Ok(kind) if kind.is_symlink() => links.push(path),
                Ok(kind) if kind.is_file() => listing.paths.push(path),
                _ => {}
            }
        }
        for link in links {
            if let Ok(target) = fs::read_link(root.join(&link)) {
                listing.paths.push(link.clone());
                listing.links.insert(link, target);
            }
        }
        for inner in listing.repositories.clone() {
            let folder = root.join(&inner);
            // A submodule that was never fetched is an empty folder.
            if depth < 3
                && folder.join(".git").symlink_metadata().is_ok()
                && let Ok(found) = Self::from_git(&folder, &[], depth + 1)
            {
                listing.take_in(found, &inner);
            }
        }
        Ok(listing)
    }

    /// Adds what was found in the folder `inner`.
    fn take_in(&mut self, found: Self, inner: &Path) {
        let place = |path: PathBuf| inner.join(path);
        self.paths.extend(found.paths.into_iter().map(place));
        self.skipped.extend(found.skipped.into_iter().map(place));
        let links = found.links.into_iter();
        self.links.extend(links.map(|(l, to)| (place(l), to)));
        self.limited |= found.limited;
    }

    /// Leaves out what no list shows, sorts, and keeps to the limit.
    fn finish(mut self, most: usize) -> Self {
        let git = self.git;
        self.paths.retain(|path| {
            !hidden(path, git) && path.to_str().is_some_and(|s| !s.contains(char::is_control))
        });
        if self.paths.len() > most {
            self.limited = true;
            self.paths = fair(std::mem::take(&mut self.paths), most);
        }
        self.paths.sort_unstable();
        self.paths.dedup();
        self
    }

    /// The same list with only the paths in `below` looked at again.
    fn patched(&self, root: &Path, below: &BTreeSet<PathBuf>) -> Result<Self, String> {
        let there = |path: &&PathBuf| root.join(path).symlink_metadata().is_ok();
        let there: Vec<_> = below.iter().filter(there).cloned().collect();
        if there.len() > MAX_LOOKUPS {
            return Self::of(root);
        }
        let mut next = Self {
            paths: self.paths.clone(),
            links: self.links.clone(),
            limited: self.limited,
            git: self.git,
            skipped: self.skipped.clone(),
            repositories: self.repositories.clone(),
            keys: OnceLock::new(),
        };
        for path in below {
            let range = next.range(path);
            next.paths.drain(range);
            next.links.retain(|link, _| !link.starts_with(path));
        }
        if !there.is_empty() {
            let found = match self.git {
                true => Self::from_git(root, &there, 0)?,
                false => walk::walk(root, &there, MAX_FILES)?,
            };
            next.repositories.extend(found.repositories.iter().cloned());
            next.take_in(found, Path::new(""));
        }
        Ok(next.finish(MAX_FILES))
    }

    /// Where `path` and everything below it is in the list.
    fn range(&self, path: &Path) -> std::ops::Range<usize> {
        let start = self.paths.partition_point(|other| other.as_path() < path);
        let below = self.paths[start..].partition_point(|other| other.starts_with(path));
        start..start + below
    }

    fn touches(&self, path: &Path) -> Touch {
        if path.as_os_str().is_empty() || path.ends_with(".git/info/exclude") {
            return Touch::Everything;
        }
        if path.ancestors().any(|above| self.skipped.contains(above)) {
            return Touch::Nothing;
        }
        if path.iter().any(|name| name == ".git") {
            return Touch::Nothing;
        }
        // These are hidden without Git, but they decide what else is listed.
        if path.ends_with(".gitignore") || path.ends_with(".ignore") {
            return Touch::Everything;
        }
        if hidden(path, self.git) {
            return Touch::Nothing;
        }
        if self
            .repositories
            .iter()
            .any(|inner| path.starts_with(inner))
        {
            return Touch::Everything;
        }
        if self
            .paths
            .binary_search_by(|p| p.as_path().cmp(path))
            .is_ok()
        {
            return Touch::File;
        }
        let mut above: Vec<_> = path.ancestors().collect();
        // The first is the folder itself, which is always there.
        above.pop();
        let new = above.into_iter().rev().find(|p| self.range(p).is_empty());
        Touch::Below(new.unwrap_or(path).to_owned())
    }

    /// What to tell the user where a file could be missing.
    pub fn limit(&self) -> Option<String> {
        self.limited.then(|| {
            let shown = count(self.paths.len());
            format!("This folder has more than {shown} files. Some are not listed.")
        })
    }

    /// The best matches first. The first search prepares the names, so call it
    /// in the background.
    pub fn find(&self, query: &Key) -> Vec<PathBuf> {
        let keys = self.keys.get_or_init(|| {
            let key = |path: &PathBuf| {
                let name = path.file_name().unwrap_or_default();
                [name.to_string_lossy(), path.to_string_lossy()].map(|text| Key::new(&text))
            };
            self.paths.iter().map(key).collect()
        });
        let ranked = keys.iter().enumerate().filter_map(|(i, [name, whole])| {
            let rank = search::rank(query, name, whole)?;
            Some((rank, i))
        });
        let mut ranked: Vec<_> = ranked.collect();
        ranked.sort_unstable();
        ranked
            .into_iter()
            .map(|(_, i)| self.paths[i].clone())
            .collect()
    }
}

/// What changed, and the list after it.
struct Look {
    listing: Arc<Listing>,
    /// Files that are new or may have new contents. Nothing if any file may.
    edited: Option<Vec<PathBuf>>,
}

/// Brings `old` up to date after changes to `paths`, or to anything if `None`.
fn look(
    root: &Path,
    old: Option<&Arc<Listing>>,
    paths: Option<BTreeSet<PathBuf>>,
) -> Result<Look, String> {
    let whole = || {
        Ok(Look {
            listing: Arc::new(Listing::of(root)?),
            edited: None,
        })
    };
    let (Some(old), Some(paths)) = (old, paths) else {
        return whole();
    };
    let mut edited = Vec::new();
    let mut below = BTreeSet::new();
    for path in paths {
        match old.touches(&path) {
            Touch::Nothing => {}
            Touch::Everything => return whole(),
            Touch::Below(path) => _ = below.insert(path),
            Touch::File => match root.join(&path).symlink_metadata() {
                // A link can lead somewhere else, which costs nothing to check.
                Ok(file) if file.is_file() && !old.links.contains_key(&path) => edited.push(path),
                _ => _ = below.insert(path),
            },
        }
    }
    below = below
        .iter()
        .filter(|path| !path.ancestors().skip(1).any(|above| below.contains(above)))
        .cloned()
        .collect();
    let listing = match below.is_empty() {
        true => old.clone(),
        false => Arc::new(old.patched(root, &below)?),
    };
    for path in &below {
        edited.extend_from_slice(&listing.paths[listing.range(path)]);
    }
    Ok(Look {
        listing,
        edited: Some(edited),
    })
}

fn open(root: &Path) -> Result<(), String> {
    if !root.is_dir() || root.is_symlink() {
        return Err("The working folder is unavailable.".into());
    }
    let list = fs::read_dir(root);
    list.map_err(|e| format!("Couldn’t list the folder. {e}"))?;
    Ok(())
}

#[expect(clippy::disallowed_methods, reason = "callers run in the background")]
fn in_git(root: &Path) -> bool {
    git::checkout_root(root).is_some()
}

/// A file of the settings that a program starts with, and not an example of one.
fn environment(name: &str) -> bool {
    let example = [".example", ".sample", ".template"];
    let settings = name == ".env" || name == ".envrc" || name.starts_with(".env.");
    settings && !example.iter().any(|end| name.ends_with(end))
}

/// Whether a file of this name usually holds passwords or keys.
pub(crate) fn may_hold_a_secret(path: &Path) -> bool {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    environment(&name) || crate::index::names_a_secret(path)
}

/// Files that Globe never names. Git lists `.github`, but also a `.env` that
/// someone forgot to ignore.
fn hidden(path: &Path, git: bool) -> bool {
    if !git {
        return path
            .iter()
            .any(|name| name.as_encoded_bytes().starts_with(b"."));
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    name == ".DS_Store" || environment(&name)
}

/// Picks `most` files so that every part of a project is there: files near the
/// root first, and a file from each folder before the second one from any.
fn fair(mut files: Vec<PathBuf>, most: usize) -> Vec<PathBuf> {
    files.sort_unstable();
    let mut turns = HashMap::<PathBuf, usize>::new();
    let ranked = files.into_iter().map(|path| {
        let folder = path.parent().unwrap_or(Path::new(""));
        let turn = match turns.get_mut(folder) {
            Some(turn) => turn,
            None => turns.entry(folder.to_owned()).or_default(),
        };
        *turn += 1;
        ((path.components().count(), *turn), path)
    });
    let mut ranked: Vec<_> = ranked.collect();
    ranked.sort_unstable();
    let mut picked = Vec::with_capacity(most);
    for alike in ranked.chunk_by(|(a, _), (b, _)| a == b) {
        // Where not all of them fit, spread what does over the alphabet.
        let room = alike.len().min(most - picked.len());
        let spread = (0..room).map(|k| alike[k * alike.len() / room].1.clone());
        picked.extend(spread);
    }
    picked
}

/// A number as people read it, such as 40,012.
pub(crate) fn count(n: usize) -> String {
    let digits = n.to_string();
    let mut text = String::new();
    for (i, digit) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

pub(crate) fn mention(path: &Path) -> String {
    let name = path.to_string_lossy();
    if name.contains(char::is_whitespace) || name.contains(['"', '\\']) {
        format!("@{}", serde_json::Value::String(name.into_owned()))
    } else {
        format!("@{name}")
    }
}
