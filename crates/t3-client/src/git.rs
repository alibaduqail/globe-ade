//! A commit belongs to a particular read in the current checkout. The worker
//! re-reads that checkout before dispatching the selected files and branch.
use crate::{Checkout, Error, Event, Shell, files, projection::decode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashSet, sync::Arc};
use uuid::Uuid;

mod index;
pub use index::{GitIndex, IndexAction};

impl Checkout {
    pub(super) fn git_current(&self, shell: &Shell, selected: Option<&str>) -> bool {
        if self.repository.is_none() {
            return self.current(shell, selected);
        }
        selected == Some(&self.thread_id) && shell.git_checkouts(&self.thread_id).contains(self)
    }

    pub(super) fn repository_id(&self) -> Option<&str> {
        self.repository.as_ref()?.orbit_repository_id.as_deref()
    }

    pub(super) fn git_target(&self) -> Value {
        let mut body = json!({"cwd":self.cwd});
        if let Some(id) = self.repository_id() {
            body["orbitRepositoryId"] = json!(id);
            body["projectId"] = json!(self.project_id);
            body["threadId"] = json!(self.thread_id);
        }
        body
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefQuery {
    pub checkout: Checkout,
    pub query: String,
    pub cursor: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GitRef {
    pub name: String,
    pub current: bool,
    pub is_default: bool,
    #[serde(default)]
    pub is_remote: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefPage {
    pub refs: Vec<GitRef>,
    pub next_cursor: Option<usize>,
    pub total_count: usize,
    pub is_repo: bool,
}

impl RefQuery {
    const LIMIT: usize = 100;

    pub(super) fn payload(&self) -> Result<Value, Error> {
        let query = self.query.trim();
        if query.encode_utf16().count() > 4096 || query.chars().any(char::is_control) {
            return Err(Error::InvalidCommand);
        }
        let mut body = self.checkout.git_target();
        body["refKind"] = json!("all");
        body["includeMatchingRemoteRefs"] = json!(true);
        body["cursor"] = json!(self.cursor);
        body["limit"] = json!(Self::LIMIT);
        if !query.is_empty() {
            body["query"] = json!(query);
        }
        Ok(body)
    }

    pub(super) fn page(&self, reply: Value) -> Result<Arc<RefPage>, Error> {
        if reply["orbitRepositoryId"].as_str() != self.checkout.repository_id() {
            return Err(Error::StaleSelection);
        }
        let page: RefPage = decode(reply)?;
        if page.refs.len() > Self::LIMIT
            || page.refs.len() > page.total_count
            || page
                .refs
                .iter()
                .any(|r| r.name.trim().is_empty() || r.name.chars().any(char::is_control))
            || page
                .next_cursor
                .is_some_and(|next| next <= self.cursor || next >= page.total_count)
        {
            return Err(Error::Protocol);
        }
        Ok(Arc::new(page))
    }
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct GitFile {
    pub path: String,
    pub insertions: u64,
    pub deletions: u64,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WorkingTree {
    root_path: Option<String>,
    files: Vec<GitFile>,
    files_omitted: Option<bool>,
    file_count: Option<usize>,
    files_digest: Option<String>,
    insertions: u64,
    deletions: u64,
}

#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    is_repo: bool,
    is_default_ref: bool,
    ref_name: Option<String>,
    head_sha: Option<String>,
    has_working_tree_changes: bool,
    working_tree: WorkingTree,
    ahead_count: u64,
    behind_count: u64,
    has_upstream: bool,
    orbit_index: Option<GitIndex>,
    orbit_repository_id: Option<String>,
    #[serde(default)]
    orbit_read_only: bool,
}

pub struct GitStatus {
    checkout: Checkout,
    scope: Uuid,
    snapshot: Snapshot,
    staged_patch: Option<Arc<str>>,
}

impl GitStatus {
    #[cfg(feature = "test-support")]
    pub fn fixture(checkout: Checkout) -> Arc<Self> {
        let sample = json!({
            "isRepo":true, "isDefaultRef":true, "refName":checkout.branch,
            "hasWorkingTreeChanges":true, "hasUpstream":false, "aheadCount":0, "behindCount":0,
            "workingTree":{"rootPath":checkout.cwd,"files":[{"path":"notes.txt","insertions":2,"deletions":0}],
                           "insertions":2,"deletions":0}
        });
        Arc::new(Self::new(checkout, Uuid::new_v4(), sample).expect("fixture status"))
    }

    pub fn checkout(&self) -> &Checkout {
        &self.checkout
    }
    pub fn is_repo(&self) -> bool {
        self.snapshot.is_repo
    }
    pub fn branch(&self) -> Option<&str> {
        self.snapshot.ref_name.as_deref()
    }
    pub fn default_branch(&self) -> bool {
        self.snapshot.is_default_ref
    }
    pub fn upstream(&self) -> Option<(u64, u64)> {
        self.snapshot
            .has_upstream
            .then_some((self.snapshot.ahead_count, self.snapshot.behind_count))
    }
    pub fn files(&self) -> &[GitFile] {
        &self.snapshot.working_tree.files
    }
    pub fn root(&self) -> &str {
        self.snapshot
            .working_tree
            .root_path
            .as_deref()
            .unwrap_or(&self.checkout.cwd)
    }

    pub fn complete(&self) -> bool {
        let tree = &self.snapshot.working_tree;
        tree.files_omitted != Some(true)
            && tree
                .file_count
                .is_none_or(|count| count == tree.files.len())
            && (self.files().is_empty() != self.snapshot.has_working_tree_changes)
    }

    pub fn can_commit(&self) -> bool {
        self.is_repo()
            && !self.snapshot.orbit_read_only
            && self.checkout.repository.as_ref().is_none_or(|folder| {
                folder.orbit_git_write.unwrap_or(true)
                    && (folder.orbit_repository_id.is_none() || self.index().is_some())
            })
            && self.root() == self.checkout.cwd
            && self.complete()
            && !self.files().is_empty()
            && self.branch().is_some_and(|branch| {
                !branch.trim().is_empty()
                    && !branch.chars().any(char::is_control)
                    && self
                        .checkout
                        .branch
                        .as_deref()
                        .is_none_or(|expected| branch == expected)
            })
    }

    pub(super) fn new(checkout: Checkout, scope: Uuid, value: Value) -> Result<Self, Error> {
        let snapshot: Snapshot = decode(value)?;
        if snapshot.orbit_repository_id.as_deref() != checkout.repository_id()
            || (checkout.repository.is_some()
                && snapshot.working_tree.root_path.as_ref() != Some(&checkout.cwd))
        {
            return Err(Error::StaleSelection);
        }
        let mut paths = HashSet::new();
        for file in &snapshot.working_tree.files {
            if !files::relative(&file.path) || !paths.insert(&file.path) {
                return Err(Error::Protocol);
            }
        }
        if let Some(index) = &snapshot.orbit_index {
            index.validate(&snapshot)?;
        }
        Ok(Self {
            checkout,
            scope,
            snapshot,
            staged_patch: None,
        })
    }

    pub(super) fn current(
        &self,
        scope: Option<Uuid>,
        shell: &Shell,
        selected: Option<&str>,
    ) -> bool {
        Some(self.scope) == scope && self.checkout.git_current(shell, selected)
    }
}

pub(super) struct Commit {
    pub status: Arc<GitStatus>,
    pub paths: Vec<String>,
    pub message: String,
}

impl Commit {
    pub fn validate(&self) -> Result<(), Error> {
        let message = self.message.trim();
        if !self.status.can_commit()
            || message.is_empty()
            || message.encode_utf16().count() > 10_000
            || message.contains('\0')
            || self.paths.is_empty()
        {
            return Err(Error::InvalidCommand);
        }
        let available: HashSet<_> = self.status.files().iter().map(|f| &f.path).collect();
        let mut seen = HashSet::new();
        for path in &self.paths {
            if !available.contains(path)
                || !seen.insert(path)
                || path.starts_with(':')
                || path.contains(['*', '[', '?', '\\'])
                || path.chars().any(char::is_control)
            {
                return Err(Error::InvalidCommand);
            }
        }
        Ok(())
    }

    pub fn prepare(&self, latest: Value) -> Result<(Progress, Value), Error> {
        let current: Snapshot = decode(latest)?;
        if current != self.status.snapshot {
            return Err(Error::StaleSelection);
        }
        let checkout = self.status.checkout.clone();
        let action_id = Uuid::new_v4().to_string();
        let mut payload = json!({"actionId":action_id,"action":"commit","cwd":checkout.cwd,
            "expectedBranch":self.status.branch(),"filePaths":self.paths,"commitMessage":self.message.trim(),
            "threadId":checkout.thread_id,"projectId":checkout.project_id});
        if let Some(id) = checkout.repository_id() {
            payload["orbitRepositoryId"] = json!(id);
        }
        if let Some(index) = self.status.index() {
            payload["revision"] = json!(index.revision());
        }
        Ok((
            Progress {
                action_id,
                checkout,
                finished: false,
            },
            payload,
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommitOutcome {
    Created { sha: Option<String> },
    Unchanged,
}

pub(super) struct Progress {
    action_id: String,
    checkout: Checkout,
    finished: bool,
}

impl Progress {
    pub(super) fn finished(&self) -> bool {
        self.finished
    }

    pub fn apply(&mut self, updates: Vec<Value>) -> Option<Event> {
        for update in updates {
            if update["actionId"] != self.action_id
                || update["cwd"] != self.checkout.cwd
                || update["action"] != "commit"
            {
                return self.finish(Err(Error::Uncertain));
            }
            match update["kind"].as_str() {
                Some("action_failed") => return self.finish(Err(Error::Rejected)),
                Some("action_finished") => {
                    let result = &update["result"];
                    let outcome = if result["action"] == "commit"
                        && ["branch", "push", "pr"]
                            .iter()
                            .all(|phase| result[*phase]["status"] == "skipped_not_requested")
                    {
                        CommitOutcome::decode(&result["commit"])
                    } else {
                        Err(Error::Uncertain)
                    };
                    return self.finish(outcome);
                }
                _ => {}
            }
        }
        None
    }

    pub fn finish(&mut self, result: Result<CommitOutcome, Error>) -> Option<Event> {
        if std::mem::replace(&mut self.finished, true) {
            return None;
        }
        Some(Event::Committed {
            checkout: self.checkout.clone(),
            result,
        })
    }
}

impl CommitOutcome {
    pub(super) fn decode(result: &Value) -> Result<Self, Error> {
        match result["status"].as_str() {
            Some("created") => Ok(Self::Created {
                sha: result["commitSha"]
                    .as_str()
                    .filter(|s| {
                        !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                    .map(str::to_owned),
            }),
            Some("skipped_no_changes") => Ok(Self::Unchanged),
            _ => Err(Error::Uncertain),
        }
    }
}
