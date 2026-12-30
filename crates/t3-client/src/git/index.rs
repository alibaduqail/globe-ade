//! Globe's index operations require a complete review on the current connection.
use super::{Error, GitStatus, Snapshot, decode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, sync::Arc};
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct GitIndex {
    revision: String,
    staged: BTreeSet<String>,
    unstaged: BTreeSet<String>,
}

impl GitIndex {
    pub fn staged(&self, path: &str) -> bool {
        self.staged.contains(path)
    }

    pub fn unstaged(&self, path: &str) -> bool {
        self.unstaged.contains(path)
    }

    pub fn staged_count(&self) -> usize {
        self.staged.len()
    }

    pub fn revision(&self) -> &str {
        &self.revision
    }

    pub(super) fn validate(&self, snapshot: &Snapshot) -> Result<(), Error> {
        let files = &snapshot.working_tree;
        if self.revision.is_empty()
            || self.revision.len() > 1024
            || files.files_digest.as_deref() != Some(&self.revision)
            || self.staged.union(&self.unstaged).count() != files.files.len()
            || files
                .files
                .iter()
                .any(|file| !self.staged(&file.path) && !self.unstaged(&file.path))
        {
            return Err(Error::Protocol);
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexAction {
    Stage(Vec<String>),
    Unstage(Vec<String>),
    Preview,
    CommitStaged(String),
}

impl IndexAction {
    pub(crate) fn method(&self) -> &'static str {
        match self {
            Self::Stage(_) => "orbit.git.stage",
            Self::Unstage(_) => "orbit.git.unstage",
            Self::Preview => "orbit.git.preview",
            Self::CommitStaged(_) => "orbit.git.commitStaged",
        }
    }

    pub(crate) fn payload(&self, status: &GitStatus) -> Result<Value, Error> {
        let index = status.index().ok_or(Error::Unsupported)?;
        if !status.can_commit() {
            return Err(Error::InvalidCommand);
        }
        let checkout = status.checkout();
        let mut body = json!({"cwd":checkout.cwd,"projectId":checkout.project_id,"threadId":checkout.thread_id});
        if let Some(id) = checkout.repository_id() {
            body["orbitRepositoryId"] = json!(id);
        }
        match self {
            Self::Preview => return Ok(body),
            Self::Stage(paths) | Self::Unstage(paths) => {
                let available = if matches!(self, Self::Stage(_)) {
                    &index.unstaged
                } else {
                    &index.staged
                };
                let mut unique = BTreeSet::new();
                if paths.is_empty()
                    || paths.len() > 512
                    || paths.iter().map(|path| path.len() + 1).sum::<usize>() > 96 << 10
                    || paths
                        .iter()
                        .any(|path| !available.contains(path) || !unique.insert(path))
                {
                    return Err(Error::InvalidCommand);
                }
                body["filePaths"] = json!(paths);
            }
            Self::CommitStaged(message) => {
                let message = message.trim();
                if index.staged.is_empty()
                    || status.staged_patch().is_none_or(str::is_empty)
                    || message.is_empty()
                    || message.encode_utf16().count() > 10_000
                    || message.contains('\0')
                {
                    return Err(Error::InvalidCommand);
                }
                body["commitMessage"] = json!(message);
            }
        }
        body["revision"] = json!(index.revision);
        body["expectedBranch"] = json!(status.branch());
        body["actionId"] = json!(Uuid::new_v4().to_string());
        Ok(body)
    }
}

impl GitStatus {
    pub fn index(&self) -> Option<&GitIndex> {
        self.snapshot.orbit_index.as_ref()
    }

    pub fn staged_patch(&self) -> Option<&str> {
        self.staged_patch.as_deref()
    }

    pub(crate) fn with_preview(&self, mut value: Value) -> Result<Self, Error> {
        if value["cwd"] != self.checkout.cwd
            || value["orbitRepositoryId"].as_str() != self.checkout.repository_id()
            || value["branch"].as_str() != self.branch()
            || value["headSha"].as_str() != self.snapshot.head_sha.as_deref()
        {
            return Err(Error::StaleSelection);
        }
        let patch: String = decode(value["stagedPatch"].take())?;
        let index: GitIndex = decode(value)?;
        if self.index() != Some(&index) {
            return Err(Error::StaleSelection);
        }
        if patch.len() > 2 << 20
            || patch.contains('\0')
            || patch.is_empty() != index.staged.is_empty()
        {
            return Err(Error::Protocol);
        }
        Ok(Self {
            checkout: self.checkout.clone(),
            scope: self.scope,
            snapshot: self.snapshot.clone(),
            staged_patch: Some(Arc::from(patch)),
        })
    }
}
