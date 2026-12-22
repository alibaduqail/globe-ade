//! Git operations for a single thread. Run these on a background thread.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

mod changes;
mod command;
pub mod github;
mod worktree;

pub use changes::{changes, commit, diff, discard, push, stage, unstage};
pub use worktree::{checkout_root, create, discover, linked_target, merge, validate};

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
