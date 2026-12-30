//! Summary for the repository picker. A full diff is only read on request.
mod nested;
use super::{
    Workspace,
    command::{bounded, run, saved, succeeded, text},
    worktree::{lock_now, refuse_in_progress, tip},
};
pub use nested::{Companion, CompanionReview, NestedWorktree};
use std::{
    ffi::OsStr,
    os::unix::ffi::OsStrExt,
    path::Path,
    process::{Command, Output},
    time::Duration,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryStatus {
    pub workspace: Workspace,
    pub branch: Option<String>,
    pub head: Option<String>,
    pub staged: usize,
    pub modified: usize,
    pub untracked: usize,
    pub conflicts: usize,
}

// Even status can start a clean filter selected by .gitattributes. Disable
// those drivers for discovery, keeping the user's ignore files and Git setup.
pub(super) fn without_filters(root: &Path, command: &mut Command) -> Result<(), String> {
    let query = [
        "config",
        "--null",
        "--name-only",
        "--get-regexp",
        r"^filter\..*\.(clean|smudge|process|required)$",
    ];
    let config = run(root, &query.map(OsStr::new))?;
    if config.status.code() == Some(1) {
        return Ok(());
    }
    let keys = succeeded(config, &query.map(OsStr::new))?;
    let mut count = 0;
    for key in keys.split(|&b| b == 0).filter(|key| !key.is_empty()) {
        if count >= 512 || key.len() > 1024 {
            return Err("Too many Git filter settings to inspect this repository safely.".into());
        }
        command.env(format!("GIT_CONFIG_KEY_{count}"), OsStr::from_bytes(key));
        command.env(
            format!("GIT_CONFIG_VALUE_{count}"),
            if key.ends_with(b".required") {
                "false"
            } else {
                ""
            },
        );
        count += 1;
    }
    command.env("GIT_CONFIG_COUNT", count.to_string());
    Ok(())
}

pub(super) fn inspect(root: &Path, args: &[&OsStr]) -> Result<Output, String> {
    let mut command = saved(root, args, None);
    without_filters(root, &mut command)?;
    bounded(&mut command, "Git", Duration::from_secs(10))
}

impl RepositoryStatus {
    pub fn read(workspace: &Workspace) -> Result<Self, String> {
        let place = workspace.place()?;
        let args = [
            "status",
            "--porcelain=v2",
            "-z",
            "--no-renames",
            "--untracked-files=normal",
            "--ignore-submodules=dirty",
        ]
        .map(OsStr::new);
        let output = succeeded(inspect(&place.root, &args)?, &args)?;
        let mut status = Self {
            workspace: workspace.clone(),
            head: place.head().ok(),
            branch: place.branch,
            staged: 0,
            modified: 0,
            untracked: 0,
            conflicts: 0,
        };
        for row in output.split(|&b| b == 0) {
            match row {
                [] => {}
                [b'?', ..] => status.untracked += 1,
                [b'u', ..] => status.conflicts += 1,
                [b'1', b' ', x, y, ..] => {
                    status.staged += usize::from(*x != b'.');
                    status.modified += usize::from(*y != b'.');
                }
                _ => return Err("Invalid Git status record.".into()),
            }
        }
        Ok(status)
    }

    pub fn local_branches(&self) -> Result<Vec<String>, String> {
        let root = self.workspace.place()?.root;
        let args = [
            "for-each-ref",
            "--format=%(refname:lstrip=2)",
            "--sort=-committerdate",
            "--count=256",
            "refs/heads/",
        ]
        .map(OsStr::new);
        Ok(text(&root, &args)?
            .lines()
            .filter(|branch| Some(*branch) != self.branch.as_deref())
            .map(str::to_owned)
            .collect())
    }

    /// Creating a branch keeps pending edits. Switching to another local tip
    /// requires a clean checkout so it cannot carry edits to a different branch.
    pub fn switch_branch(&self, name: &str, create: bool) -> Result<(), String> {
        if matches!(self.workspace, Workspace::Project(_)) {
            return Err("Choose a repository first.".into());
        }
        let root = self.workspace.place()?.root;
        let _exclusive = lock_now(&root)?;
        if name.is_empty()
            || name.starts_with('-')
            || name == "HEAD"
            || text(
                &root,
                &["check-ref-format", "--branch", name].map(OsStr::new),
            )
            .as_deref()
                != Ok(name)
        {
            return Err("Enter a valid local branch name.".into());
        }
        let current = Self::read(&self.workspace)?;
        if current.head != self.head || current.branch != self.branch {
            return Err("The current branch or commit changed. Refresh and try again.".into());
        }
        if current.head.is_none() {
            return Err("Make the first commit before switching branches.".into());
        }
        refuse_in_progress(&root)?;
        if !create {
            if current.branch.is_none() {
                return Err(
                    "Create a branch to keep this detached commit before switching.".into(),
                );
            }
            if current.staged + current.modified + current.conflicts + current.untracked > 0 {
                return Err("Commit or stash pending changes before switching branches.".into());
            }
            if tip(&root, name)?.is_none() {
                return Err("No local branch with that name.".into());
            }
        }
        let mut args = vec![
            "switch",
            "--no-guess",
            "--no-overwrite-ignore",
            "--no-recurse-submodules",
        ];
        if create {
            args.push("--create");
        }
        args.push(name);
        let args: Vec<_> = args.into_iter().map(OsStr::new).collect();
        let mut command = saved(&root, &args, None);
        succeeded(
            bounded(&mut command, "Git", Duration::from_secs(60))?,
            &args,
        )?;
        Ok(())
    }
}
