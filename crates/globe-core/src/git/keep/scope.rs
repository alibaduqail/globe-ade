use super::{Image, Kept, NESTED, Stop, Target};
use crate::git::{NestedWorktree, checkout_root, command::git, validate};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs,
    io::ErrorKind,
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::Path,
};

pub(in crate::git) const CHANGED: &str =
    "The repositories in this worktree changed. Files must stay as they are.";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::git) struct Identity {
    folder: (u64, u64),
    project: (u64, u64),
    admin: (u64, u64),
    branch: Option<String>,
}

impl Identity {
    pub(in crate::git) fn read(
        target: &Target,
        index: &Path,
        branch: Option<String>,
    ) -> Result<Self, String> {
        let id = |path: &Path| {
            let metadata = path.symlink_metadata().map_err(|_| CHANGED)?;
            metadata
                .is_dir()
                .then(|| (metadata.dev(), metadata.ino()))
                .ok_or(CHANGED)
        };
        Ok(Self {
            folder: id(&target.root)?,
            project: id(&target.project)?,
            admin: id(index.parent().ok_or(CHANGED)?)?,
            branch,
        })
    }
}

// NestedWorktree only creates checkouts one or two levels below the thread's
// cwd. Git status can hide either level, including the whole ignored subtree.
pub(super) fn discover(target: &Target, stop: &Stop) -> Result<BTreeMap<String, Target>, String> {
    let place = validate(target)?;
    let mut found = BTreeMap::new();
    if place.cwd != place.root.join(&target.tree.subdir) {
        if !target.tree.companions.is_empty() {
            return Err(CHANGED.into());
        }
        return Ok(found);
    }
    if checkout_root(&place.cwd) != Some(&place.root) {
        return Err(NESTED.into());
    }
    let parent = Target {
        root: place.root.clone(),
        ..target.clone()
    };
    let mut pending = vec![place.cwd.clone()];
    let mut remaining = 16_384usize;
    while let Some(folder) = pending.pop() {
        for entry in fs::read_dir(&folder).map_err(|_| NESTED)? {
            if stop.stopped() {
                return Err("Stopped.".into());
            }
            remaining = remaining
                .checked_sub(1)
                .ok_or("Too many entries to check for nested repositories.")?;
            let entry = entry.map_err(|_| NESTED)?;
            if entry.file_name() == ".git" || !entry.file_type().map_err(|_| NESTED)?.is_dir() {
                continue;
            }
            let path = entry.path();
            let marker = path.join(".git").symlink_metadata();
            match marker {
                Err(e) if e.kind() == ErrorKind::NotFound => {
                    if folder == place.cwd {
                        pending.push(path);
                    }
                    continue;
                }
                Ok(info) if info.is_file() => {}
                _ => return Err(NESTED.into()),
            }
            let relative = path.strip_prefix(&place.root).map_err(|_| NESTED)?;
            let tracked = git(
                &place.root,
                &[
                    OsStr::new("ls-files"),
                    "--stage".as_ref(),
                    "-z".as_ref(),
                    "--".as_ref(),
                    relative.as_os_str(),
                ],
            )?;
            if tracked.starts_with(b"160000 ")
                && tracked
                    .splitn(2, |b| *b == b'\t')
                    .nth(1)
                    .and_then(|name| name.strip_suffix(b"\0"))
                    == Some(relative.as_os_str().as_encoded_bytes())
            {
                // The parent owns the gitlink. keep() rejects a dirty submodule.
                continue;
            }
            if !tracked.is_empty() || found.len() >= 128 {
                return Err(NESTED.into());
            }
            let nested = NestedWorktree::existing(&parent, &path).map_err(|_| NESTED)?;
            let name = path
                .strip_prefix(&place.cwd)
                .ok()
                .and_then(Path::to_str)
                .filter(|s| {
                    s.trim() == *s && s.len() <= 160 && !s.contains(|c: char| matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
                })
                .ok_or(NESTED)?;
            found.insert(name.to_owned(), nested.target().clone());
        }
    }
    // A removed checkout must not silently disappear from the next snapshot.
    for companion in &target.tree.companions {
        let name = companion.relative().to_str().ok_or(CHANGED)?;
        if found
            .get(name)
            .is_none_or(|child| child.project != companion.project())
        {
            return Err(CHANGED.into());
        }
    }
    Ok(found)
}

pub(in crate::git) struct Pair<'a> {
    pub target: Target,
    pub before: &'a Image,
    pub after: &'a Image,
    pub prefix: String,
}

impl Kept {
    pub fn repositories(&self) -> impl Iterator<Item = &str> {
        self.repositories.keys().map(String::as_str)
    }

    pub fn same_scope(&self, other: &Self) -> bool {
        self.primary.identity == other.primary.identity
            && self.primary.subfolder == other.primary.subfolder
            && self.repositories.len() == other.repositories.len()
            && self.repositories.iter().all(|(name, saved)| {
                saved.identity.is_some()
                    && other
                        .repositories
                        .get(name)
                        .is_some_and(|now| now.identity == saved.identity)
            })
    }

    pub(in crate::git) fn pairs<'a>(
        &'a self,
        other: &'a Self,
        target: &Target,
        stop: &Stop,
    ) -> Result<Vec<Pair<'a>>, String> {
        if !self.same_scope(other) {
            return Err(CHANGED.into());
        }
        let live = discover(target, stop)?;
        if live.keys().ne(self.repositories.keys()) {
            return Err(CHANGED.into());
        }
        let mut pairs = vec![Pair {
            target: target.clone(),
            before: &self.primary,
            after: &other.primary,
            prefix: String::new(),
        }];
        for (prefix, target) in live {
            pairs.push(Pair {
                target,
                before: &self.repositories[&prefix],
                after: &other.repositories[&prefix],
                prefix,
            });
        }
        Ok(pairs)
    }
}

pub(in crate::git) fn child<T>(
    repositories: &BTreeMap<String, T>,
    target: &Target,
    path: &[u8],
) -> bool {
    path.strip_suffix(b"/")
        .and_then(|p| {
            Path::new(OsStr::from_bytes(p))
                .strip_prefix(&target.tree.subdir)
                .ok()
        })
        .and_then(Path::to_str)
        .is_some_and(|p| repositories.contains_key(p))
}
