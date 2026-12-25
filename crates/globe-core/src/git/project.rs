//! The folder a user chose: whether Git can keep it, and what it has that isn't
//! committed.
use super::{
    Area, Change, Changes, Stop, Target, changes,
    changes::status,
    command::{git, run, text},
    commit, merge, stage,
    worktree::{Checkout, name_files},
};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::Duration,
};

#[cfg(test)]
mod tests;

/// Whether Git can be started. On a Mac without Apple's developer tools,
/// starting it would open a system dialog, so this asks for the tools instead.
pub fn installed() -> bool {
    if !cfg!(target_os = "macos") {
        return Path::new("/usr/bin/git").is_file();
    }
    let mut ask = Command::new("/usr/bin/xcode-select");
    ask.arg("-p").stdin(Stdio::null()).stdout(Stdio::null());
    super::command::bounded(&mut ask, "xcode-select", Duration::from_secs(10))
        .is_ok_and(|output| output.status.success())
}

/// Makes a new folder a repository with one empty commit, so that threads can
/// have copies of it at once.
pub fn init(project: &Path) -> Result<(), String> {
    git(project, &["init", "--quiet"].map(OsStr::new))?;
    // Finder leaves this file in each folder it shows. It would count as an edit
    // that isn't committed, and block every merge.
    let exclude = project.join(".git/info/exclude");
    fs::create_dir_all(project.join(".git/info")).map_err(|e| e.to_string())?;
    #[expect(
        clippy::disallowed_methods,
        reason = "Git's own file in the user's project, like the ones Git just wrote"
    )]
    fs::write(exclude, ".DS_Store\n").map_err(|e| e.to_string())?;
    // Git refuses to commit for someone it has no name for.
    let known = run(project, &["var", "GIT_COMMITTER_IDENT"].map(OsStr::new))?;
    if !known.status.success() {
        let name = std::env::var("USER").unwrap_or_else(|_| "me".into());
        let email = format!("{name}@localhost");
        git(project, &["config", "user.name", &name].map(OsStr::new))?;
        git(project, &["config", "user.email", &email].map(OsStr::new))?;
    }
    let first = [
        "commit",
        "--quiet",
        "--allow-empty",
        "--no-gpg-sign",
        "-m",
        "Start the project",
    ];
    git(project, &first.map(OsStr::new)).map(drop)
}

/// What the user's own folder is at, before a thread starts from it or gives
/// something back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Standing {
    pub branch: Option<String>,
    /// Files with changes that no commit has. A new thread doesn't get them.
    pub uncommitted: Vec<PathBuf>,
}

impl Standing {
    /// Why the work of a thread can't come into this folder now, in words for
    /// someone who doesn't use Git. Whatever is in the folder stays as it is.
    pub fn refuses(&self, target: &Target, work: &Changes) -> Option<String> {
        let Some(base) = &target.tree.base else {
            return Some("This thread didn’t start from a branch, so Globe can’t tell where its changes belong.".into());
        };
        let conflicts: Vec<_> = work
            .files
            .iter()
            .filter(|file| file.kind == 'U')
            .map(|file| file.path.as_path())
            .chain(work.markers.iter().map(|(_, path)| path.as_path()))
            .collect();
        if !conflicts.is_empty() {
            return Some(format!(
                "Two versions of {} still have to be put together. Ask the agent to resolve the conflict first.",
                name_files(&conflicts)
            ));
        }
        if work.branch.is_none() {
            return Some(
                "The agent left a Git step unfinished in its copy. Ask it to finish that first."
                    .into(),
            );
        }
        if self.branch.as_ref() != Some(base) {
            return Some(format!(
                "This thread started from {base}, and your project is on {} now. Switch your project back to {base} first.",
                self.branch.as_deref().unwrap_or("no branch")
            ));
        }
        if !self.uncommitted.is_empty() {
            let files: Vec<_> = self.uncommitted.iter().map(PathBuf::as_path).collect();
            return Some(format!(
                "Your project folder has edits that aren’t committed in Git: {}. Commit them first, so that nothing of yours gets lost.",
                name_files(&files)
            ));
        }
        None
    }
}

/// Puts all of a thread's work into the user's folder: what isn't committed yet
/// in one commit, and then a merge. `reviewed` is what the user was asked about,
/// and nothing newer goes along. Until the merge, the user's folder isn't touched.
pub fn bring_home(
    target: &Target,
    reviewed: &Changes,
    message: &str,
    stop: &Stop,
) -> Result<(), String> {
    if let Some(why) = standing(&target.project)?.refuses(target, reviewed) {
        return Err(why);
    }
    let area = |of: &Changes, area| -> Vec<Change> {
        let files = of.files.iter().filter(|file| file.area == area);
        files.cloned().collect()
    };
    let working = area(reviewed, Area::Working);
    if !working.is_empty() {
        stage(target, &working)?;
    }
    let mut now = changes(target)?;
    let paths = |of: &Changes| -> BTreeSet<PathBuf> {
        of.files.iter().map(|file| file.path.clone()).collect()
    };
    // What was staged before is as it was, unless it was staged again just now.
    let as_before = area(reviewed, Area::Staged).into_iter().all(|file| {
        now.files.contains(&file) || working.iter().any(|newer| newer.path == file.path)
    });
    if now.head != reviewed.head
        || !as_before
        || paths(&now) != paths(reviewed)
        || !area(&now, Area::Working).is_empty()
    {
        return Err("The files changed while you were deciding. Look at them again first.".into());
    }
    if !area(&now, Area::Staged).is_empty() {
        commit(target, message, &now, stop)?;
        now = changes(target)?;
        // Nothing but that commit may come along.
        let before = text(&target.root, &["rev-parse", "HEAD~1"].map(OsStr::new))?;
        if before != reviewed.head {
            return Err(
                "The thread got other commits meanwhile. Look at its changes again first.".into(),
            );
        }
    }
    merge(target, &now, stop)
}

pub fn standing(project: &Path) -> Result<Standing, String> {
    let status = status(&Checkout::open(project)?.root, None)?;
    let files: BTreeSet<_> = status.files.into_iter().map(|file| file.path).collect();
    Ok(Standing {
        branch: status.branch,
        uncommitted: files.into_iter().collect(),
    })
}
