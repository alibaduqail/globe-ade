//! What an agent changed in its worktree: the feature `changes`.

use crate::ChangeId;
use serde::{Deserialize, Serialize};

/// The changed files of a thread, for `list_changes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeList {
    pub files: Vec<ChangedFile>,
    /// How many there are. `files` can be the first part of them.
    pub total: u64,
}

/// One file can be in the list once for each [`Area`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub id: ChangeId,
    /// A name to show, relative to the worktree. It names no file: what can't
    /// be shown in it is replaced.
    pub path: String,
    /// What a moved file was called before, to show.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub area: Area,
    pub kind: ChangeKind,
    /// Lines. Both are missing when nobody counted them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u64>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub binary: bool,
}

/// How far a change has come.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Area {
    Working,
    Staged,
    Committed,
    /// An area from a newer host.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    /// Such as a file that became a link.
    TypeChanged,
    Conflicted,
    /// A kind from a newer host.
    #[serde(other)]
    Unknown,
}

/// The diff of one file, for `read_change`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangeDiff {
    /// A unified diff. Empty for a binary or an empty file.
    pub diff: String,
    /// There is more of it than `diff` has.
    #[serde(default, skip_serializing_if = "is_false")]
    pub cut: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub binary: bool,
}

fn is_false(value: &bool) -> bool {
    !value
}
