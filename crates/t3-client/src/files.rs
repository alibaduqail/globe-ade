//! File operations stay on the server. A caller cannot choose a new working
//! directory by editing a request or resolve a path in the window's project.
mod save;
pub use save::FileSave;

use crate::{Error, Shell, projection::decode};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{ops::Range, sync::Arc};
use uuid::Uuid;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackedFolder {
    pub path: String,
    pub name: String,
    pub orbit_repository_id: Option<String>,
    pub orbit_git_write: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Checkout {
    pub thread_id: String,
    pub project_id: String,
    pub cwd: String,
    pub branch: Option<String>,
    pub worktree: bool,
    pub repository: Option<Arc<TrackedFolder>>,
}

impl Checkout {
    pub(super) fn current(&self, shell: &Shell, selected: Option<&str>) -> bool {
        selected == Some(self.thread_id.as_str())
            && shell.checkout(&self.thread_id).as_ref() == Some(self)
    }
}

impl Shell {
    pub fn checkout(&self, id: &str) -> Option<Checkout> {
        let mut threads = self.threads.iter().filter(|t| t.id == id);
        let thread = threads.next()?;
        let mut projects = self.projects.iter().filter(|p| p.id == thread.project_id);
        let project = projects.next()?;
        if threads.next().is_some() || projects.next().is_some() {
            return None;
        }
        let cwd = thread
            .worktree_path
            .as_ref()
            .unwrap_or(&project.workspace_root);
        if cwd.trim().is_empty() {
            return None;
        }
        Some(Checkout {
            thread_id: id.into(),
            project_id: project.id.clone(),
            cwd: cwd.clone(),
            branch: thread.branch.clone(),
            worktree: thread.worktree_path.is_some(),
            repository: None,
        })
    }

    /// File editing and terminals always use checkout(). A project folder never
    /// substitutes for an isolated worktree, even if they have the same branch.
    pub fn git_checkouts(&self, id: &str) -> Vec<Checkout> {
        let Some(base) = self.checkout(id) else {
            return Vec::new();
        };
        let mut choices = vec![base.clone()];
        if base.worktree {
            return choices;
        }
        let Some(project) = self.projects.iter().find(|p| p.id == base.project_id) else {
            return choices;
        };
        let folders = &project.tracked_folders;
        if folders.is_empty() || folders.len() > 128 {
            return choices;
        }
        let mut paths = std::collections::HashSet::new();
        let mut ids = std::collections::HashSet::new();
        paths.insert(&base.cwd);
        if folders.iter().any(|folder| {
            !paths.insert(&folder.path)
                || folder
                    .orbit_repository_id
                    .as_ref()
                    .is_some_and(|id| !ids.insert(id))
        }) {
            return choices;
        }
        let worktrees: std::collections::HashSet<_> = self
            .threads
            .iter()
            .filter_map(|t| t.worktree_path.as_deref())
            .collect();
        for folder in folders {
            let path = &folder.path;
            if !path.starts_with('/')
                || path.len() > 16 * 1024
                || path.chars().any(char::is_control)
                || path[1..]
                    .split('/')
                    .any(|s| matches!(s, "" | "." | "..") || s.eq_ignore_ascii_case(".git"))
                || folder.name.trim().is_empty()
                || folder.name.chars().any(char::is_control)
                || folder.orbit_repository_id.is_some() != folder.orbit_git_write.is_some()
                || folder
                    .orbit_repository_id
                    .as_ref()
                    .is_some_and(|id| Uuid::parse_str(id).is_err())
                || worktrees.contains(path.as_str())
            {
                continue;
            }
            choices.push(Checkout {
                cwd: path.clone(),
                repository: Some(Arc::new(folder.clone())),
                branch: None,
                ..base.clone()
            });
        }
        choices
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileRequest {
    pub checkout: Checkout,
    pub operation: Read,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Read {
    Search(String),
    Open(String),
}

pub enum Files {
    List { paths: Vec<String>, truncated: bool },
    Text(Preview),
}

pub struct Preview {
    pub path: String,
    pub bytes: u64,
    pub truncated: bool,
    contents: String,
    lines: Vec<Range<usize>>,
    source: Option<Arc<save::Source>>,
}

impl Preview {
    pub fn contents(&self) -> &str {
        &self.contents
    }
    pub fn line_count(&self) -> usize {
        self.lines.len()
    }
    pub fn line(&self, index: usize) -> Option<&str> {
        self.lines
            .get(index)
            .map(|at| self.contents[at.clone()].trim_end_matches(['\r', '\n']))
    }
}

#[derive(Deserialize)]
struct Matches {
    entries: Vec<Entry>,
    truncated: bool,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    kind: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Text {
    relative_path: String,
    contents: String,
    byte_length: u64,
    truncated: bool,
    exists: Option<bool>,
    #[serde(default)]
    read_only: bool,
}

impl Text {
    fn preview(mut self, checkout: &Checkout, scope: Uuid) -> Files {
        let mut lines = Vec::new();
        let mut start = 0;
        for line in self.contents.split_inclusive('\n').take(MAX_LINES) {
            let end = start + line.len();
            lines.push(start..end);
            start = end;
        }
        if start < self.contents.len() {
            self.truncated = true;
            self.contents.truncate(start);
        }
        Files::Text(Preview {
            source: save::Source::from_read(&self, checkout, scope),
            path: self.relative_path,
            bytes: self.byte_length,
            truncated: self.truncated,
            contents: self.contents,
            lines,
        })
    }
}

const MAX_ENTRIES: usize = 200;
const MAX_LINES: usize = 100_000;

// The RPC also accepts absolute paths. The native browser only needs names
// relative to the visible checkout, including names with spaces.
pub(super) fn relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with(['/', '\\'])
        && !path.starts_with("~/")
        && !path.starts_with("~\\")
        && path.encode_utf16().count() <= 4096
        && !path.contains(['\0', '\n', '\r'])
        && path.as_bytes().get(1) != Some(&b':')
        && path
            .split(['/', '\\'])
            .all(|s| !matches!(s, "" | "." | ".."))
}

impl FileRequest {
    #[cfg(feature = "test-support")]
    pub fn fixture(&self, contents: &str, truncated: bool) -> Arc<Files> {
        let Read::Open(path) = &self.operation else {
            panic!("the fixture needs a file path")
        };
        let file = json!({
            "relativePath":path, "contents":contents, "byteLength":contents.len(),
            "exists":true, "truncated":truncated,
        });
        Arc::new(self.result(file, Uuid::nil()).expect("valid file fixture"))
    }

    pub(super) fn method(&self) -> &'static str {
        match self.operation {
            Read::Search(_) => "projects.searchEntries",
            Read::Open(_) => "projects.readFile",
        }
    }

    pub(super) fn payload(&self, shell: &Shell, current: Option<&str>) -> Result<Value, Error> {
        if !self.checkout.current(shell, current) {
            return Err(Error::StaleSelection);
        }
        let cwd = &self.checkout.cwd;
        match &self.operation {
            Read::Search(query) if query.encode_utf16().count() <= 256 => {
                Ok(json!({"cwd":cwd,"query":query.trim(),"limit":MAX_ENTRIES,"kind":"file"}))
            }
            Read::Open(path) if relative(path) => Ok(json!({"cwd":cwd,"relativePath":path})),
            _ => Err(Error::InvalidCommand),
        }
    }

    pub(super) fn result(&self, value: Value, scope: Uuid) -> Result<Files, Error> {
        match &self.operation {
            Read::Search(_) => {
                let list: Matches = decode(value)?;
                let mut paths = Vec::new();
                let mut truncated = list.truncated;
                for row in list.entries {
                    if row.kind == "file" && relative(&row.path) {
                        if paths.len() == MAX_ENTRIES {
                            truncated = true;
                            break;
                        }
                        paths.push(row.path);
                    }
                }
                Ok(Files::List { paths, truncated })
            }
            Read::Open(path) => {
                let file: Text = decode(value)?;
                if file.relative_path != *path || file.exists == Some(false) {
                    return Err(Error::Protocol);
                }
                Ok(file.preview(&self.checkout, scope))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absolute_and_parent_paths_cannot_become_file_reads() {
        for name in [
            "/tmp/test",
            "../key",
            "~/key",
            r"~\key",
            "abc/../key",
            "./key",
            r"C:\root",
            r"..\key",
            r"\\server\share",
            "trick\nname",
            "",
        ] {
            assert!(!relative(name), "{name}");
        }
        for name in ["file with spaces ", " name", "src/🦀.rs", "lib/rtl.txt"] {
            assert!(relative(name), "{name}");
        }
    }
}
