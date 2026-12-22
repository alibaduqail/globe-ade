//! Git operations for a single thread. Run these on a background thread.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

mod changes;
mod command;
pub mod github;
mod worktree;

pub use changes::{changes, commit, diff, discard, push, stage, unstage};
pub use worktree::{checkout_root, create, discover, linked_target, merge, validate};

// An origin URL can include credentials. Callers only need equality.
#[derive(PartialEq, Eq, Hash)]
pub struct RemoteOrigin(String);

pub fn local_origin(root: &Path) -> Option<RemoteOrigin> {
    if !root.join(".git").is_dir() {
        return None;
    }
    let url = command::text(
        root,
        &[
            "config",
            "--local",
            "--no-includes",
            "--get",
            "remote.origin.url",
        ]
        .map(std::ffi::OsStr::new),
    )
    .ok()?;
    (!url.is_empty() && (url.contains(':') || Path::new(&url).is_absolute()))
        .then_some(RemoteOrigin(url))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    pub root: PathBuf,
    pub branch: Option<String>,
    pub head: String,
    pub branches: Vec<String>,
    pub dirty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    pub branch: String,
    pub base: Option<String>,
    pub start: String,
    pub subdir: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub project: PathBuf,
    pub root: PathBuf,
    pub tree: Worktree,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Area {
    Working,
    Staged,
    Committed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    pub area: Area,
    pub kind: char,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changes {
    pub head: String,
    pub merged: bool,
    pub files: Vec<Change>,
    pub commits: usize,
    pub has_origin: bool,
}
