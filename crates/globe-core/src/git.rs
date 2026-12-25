//! Git operations for a single thread. Run these on a background thread.
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

mod changes;
mod command;
pub mod github;
mod guard;
mod worktree;

pub use changes::{
    Lines, Preview, changes, commit, count, diff, discard, preview, push, stage, unstage,
};
pub use guard::guarded;
use worktree::validate;
pub use worktree::{checkout_root, create, discover, linked_target, merge};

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

/// The folder a thread works in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Workspace {
    /// The project itself, for a thread without a worktree.
    Project(PathBuf),
    Worktree(Target),
}

impl Workspace {
    pub fn path(&self) -> PathBuf {
        match self {
            Self::Project(path) => path.clone(),
            Self::Worktree(target) => target.root.join(&target.tree.subdir),
        }
    }

    /// Checking a worktree runs Git, so do that on a background thread.
    pub fn check(&self) -> Result<Checked, String> {
        match self {
            Self::Project(path) => Ok(path.clone()),
            Self::Worktree(target) => validate(target),
        }
        .map(Checked)
    }
}

/// A folder that passed [`Workspace::check`] just now. Everything that starts a
/// process takes one, and starting uses it up: the branch can change while the
/// process runs, so a restart checks again. Keep it without `Clone`.
#[derive(Debug, PartialEq, Eq)]
pub struct Checked(PathBuf);

impl Checked {
    pub fn into_path(self) -> PathBuf {
        self.0
    }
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
