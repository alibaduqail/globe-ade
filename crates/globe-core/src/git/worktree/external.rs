//! Existing checkouts offered as ordinary projects. No ownership passes to Globe.
use super::{BRANCH, Checkout, RepositoryScope, canonical, commit_id, repository_of};
use crate::git::command::{bounded, saved, succeeded};
use std::{
    ffi::OsStr,
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone)]
pub struct ExternalWorktree {
    pub root: PathBuf,
    pub branch: Option<String>,
    pub head: String,
    folder: (u64, u64),
    repository: (u64, u64),
}

impl ExternalWorktree {
    pub fn recheck(&self, project: &Path) -> Result<(), String> {
        let changed = "This worktree changed. Choose it again.";
        let (source, common, _) = repository_of(project)?;
        if source == self.root
            || RepositoryScope::identity(&common)? != self.repository
            || RepositoryScope::identity(&self.root)? != self.folder
            || canonical(&self.root)? != self.root
            || !gitfile(&self.root)
        {
            return Err(changed.into());
        }
        let checkout = Checkout::open(&self.root)?;
        if checkout.branch != self.branch
            || checkout.head.as_ref() != Some(&self.head)
            || !checkout.linked_at(&self.root, &common)?
        {
            return Err(changed.into());
        }
        Ok(())
    }
}

fn gitfile(root: &Path) -> bool {
    root.join(".git")
        .symlink_metadata()
        .is_ok_and(|file| file.is_file() && file.len() <= 1 << 20)
}

pub fn list(project: &Path, profile: Option<&Path>) -> Result<Vec<ExternalWorktree>, &'static str> {
    let unavailable =
        "Couldn’t read this project’s Git worktrees. Check the checkout and try again.";
    let (source, common, _) = repository_of(project).map_err(|_| unavailable)?;
    let repository = RepositoryScope::identity(&common).map_err(|_| unavailable)?;
    let managed = profile
        .map(|dir| dir.join("worktrees"))
        .map(|dir| dir.canonicalize().unwrap_or(dir));
    let args = ["worktree", "list", "--porcelain", "-z"].map(OsStr::new);
    let mut cmd = saved(&source, &args, None);
    let output = bounded(&mut cmd, "Git", Duration::from_secs(10))
        .and_then(|out| succeeded(out, &args))
        .map_err(|_| unavailable)?;
    let mut fields = output.split(|&b| b == 0);
    // Git lists the primary checkout first, even when called from a linked tree.
    let _ = fields.find(|field| field.is_empty());
    let mut choices = Vec::new();
    let mut remaining = 512;
    while let Some(path) = fields.next().filter(|field| !field.is_empty()) {
        if remaining == 0 {
            return Err(
                "This project has over 512 worktrees. Choose Open folder to select one directly.",
            );
        }
        remaining -= 1;
        let mut record = fields.by_ref().take_while(|field| !field.is_empty());
        let head = record.next();
        let kind = record.next();
        let extra = record.count();
        // Extra fields mark locked or prunable worktrees, including partial creations.
        let (Some(path), Some(head), Some(kind), 0) =
            (path.strip_prefix(b"worktree "), head, kind, extra)
        else {
            continue;
        };
        let (Ok(path), Ok(head), Ok(kind)) = (
            std::str::from_utf8(path),
            std::str::from_utf8(head),
            std::str::from_utf8(kind),
        ) else {
            continue;
        };
        let Some(head) = head.strip_prefix("HEAD ").filter(|h| commit_id(h).is_ok()) else {
            continue;
        };
        let branch = if kind == "detached" {
            None
        } else if let Some(name) = kind.strip_prefix(BRANCH).filter(|name| !name.is_empty()) {
            Some(name.to_owned())
        } else {
            continue;
        };
        let root = Path::new(path);
        if !root.is_absolute()
            || root == source
            || path.chars().any(char::is_control)
            || managed.as_ref().is_some_and(|dir| root.starts_with(dir))
            || root.canonicalize().as_deref().ok() != Some(root)
            || !gitfile(root)
        {
            continue;
        }
        let Ok(folder) = RepositoryScope::identity(root) else {
            continue;
        };
        choices.push(ExternalWorktree {
            root: root.to_owned(),
            branch,
            head: head.to_owned(),
            folder,
            repository,
        });
    }
    Ok(choices)
}
