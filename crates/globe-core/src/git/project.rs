//! The folder a user chose: whether Git can keep it, and what it has that isn't
//! committed.
use super::{
    Area, Change, Changes, Merged, Stop, Target, Workspace, changes,
    changes::status,
    command::{STAND_IN, git, run, text},
    commit, stage,
    worktree::{Checkout, in_the_way, merge_beside, name_files, would_overwrite},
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
pub(super) mod tests;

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
    // that isn't committed.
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
        git(project, &["config", STAND_IN, "true"].map(OsStr::new))?;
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
    /// Those that Git knows. A merge could write over an edit in one.
    edited: Vec<PathBuf>,
    root: PathBuf,
}

impl Standing {
    /// Why the work of a thread can't come into this folder now, in words for
    /// someone who doesn't use Git. Whatever is in the folder stays as it is.
    pub fn refuses(&self, target: &Target, work: &Changes) -> Option<String> {
        if let Err(why) = target.tree.require_full_checkout() {
            return Some(why);
        }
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
        if !self.edited.is_empty() {
            let files: Vec<_> = self.edited.iter().map(PathBuf::as_path).collect();
            return Some(format!(
                "Your project folder has edits that aren’t committed in Git: {}. Commit them first, so that nothing of yours gets lost.",
                name_files(&files)
            ));
        }
        // Asked before anything is committed. The merge asks again.
        let files = || {
            let mut files = work.files.iter();
            std::iter::from_fn(move || files.find(|f| f.area != Area::Committed || !work.merged))
        };
        let added = files().filter(|file| !matches!(file.kind, 'M' | 'T' | 'D'));
        let added: Vec<_> = added.map(|file| file.path.as_path()).collect();
        let deleted = files().filter(|file| file.kind == 'D');
        let deleted = deleted.map(|file| file.path.as_path());
        let moved = files().filter_map(|file| file.from.as_deref());
        let removed: Vec<_> = deleted.chain(moved).collect();
        match in_the_way(&self.root, &added, &removed) {
            Ok(own) if own.is_empty() => None,
            Ok(own) => Some(would_overwrite(&own)),
            Err(why) => Some(why),
        }
    }
}

/// What came of [`bring_home`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Brought {
    /// Nothing if the project went on from there at once.
    pub merged: Option<Merged>,
    /// Files that weren't open when the commit began, so a hook wrote them.
    pub left: Vec<PathBuf>,
}

/// Puts all of a thread's work into the user's folder: what isn't committed yet
/// in one commit, and then a merge. `reviewed` is what the user was asked about,
/// and nothing newer goes along. Until the merge, the user's folder isn't touched.
/// What a hook of the project writes meanwhile stays in the thread's copy.
pub fn bring_home(
    target: &Target,
    reviewed: &Changes,
    message: &str,
    stop: &Stop,
) -> Result<Brought, String> {
    if let Some(why) = standing(&target.project)?.refuses(target, reviewed) {
        return Err(why);
    }
    let workspace = Workspace::from(target);
    let place = workspace.place()?;
    if workspace != reviewed.workspace
        || place.branch != reviewed.branch
        || place.head()? != reviewed.head
    {
        return Err(
            "The thread’s branch or commits changed. Review the changes again first.".into(),
        );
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
    // Staged together, a file that is gone and a new one can be one that moved. So
    // this compares paths, and not changes.
    let paths = |of: &Changes| -> BTreeSet<PathBuf> {
        let open = of.files.iter().filter(|file| file.area != Area::Committed);
        open.flat_map(Change::paths).map(Path::to_owned).collect()
    };
    // What was staged before is as it was, unless it was staged again just now.
    let staged = area(&now, Area::Staged);
    let as_before = area(reviewed, Area::Staged).into_iter().all(|file| {
        let same = |now: &Change| now.path == file.path && now.seen == file.seen;
        let gone = |now: &Change| file.kind == 'D' && now.from.as_ref() == Some(&file.path);
        staged.iter().any(|now| same(now) || gone(now))
            || working
                .iter()
                .flat_map(Change::paths)
                .any(|newer| newer == file.path)
    });
    if now.head != reviewed.head
        || now.branch != reviewed.branch
        || !now.runs.known(&reviewed.runs)
        || !as_before
        || paths(&now) != paths(reviewed)
        || !area(&now, Area::Working).is_empty()
    {
        return Err("The files changed while you were deciding. Look at them again first.".into());
    }
    let commits = !staged.is_empty();
    if commits {
        // A hook may stage more files or rewrite one that was already staged.
        let tree = text(&target.root, &["write-tree".as_ref()])?;
        commit(target, message, &now, stop)?;
        now = changes(target)?;
        let parents = format!("{}^@", now.head);
        let committed = format!("{}^{{tree}}", now.head);
        let actual = text(
            &target.root,
            &["rev-parse", &parents, &committed].map(OsStr::new),
        )?;
        if now.branch != reviewed.branch
            || !actual.lines().eq([reviewed.head.as_str(), tree.as_str()])
        {
            return Err(
                "The thread’s branch or commit changed. Nothing was added to your project. Review the thread’s changes again.".into(),
            );
        }
    }
    // The words are on the commit already if it is all there is.
    let last = || text(&target.root, &["log", "-1", "--format=%s"].map(OsStr::new));
    let on_it = now.commits == 1 && (commits || last()? == message);
    let said = (!on_it).then_some(message);
    let left = now.files.iter().filter(|f| f.area != Area::Committed);
    let left: BTreeSet<_> = left.map(|file| file.path.clone()).collect();
    Ok(Brought {
        merged: merge_beside(target, &now, said, stop)?,
        left: left.into_iter().collect(),
    })
}

pub fn standing(project: &Path) -> Result<Standing, String> {
    let root = Checkout::open(project)?.root;
    let status = status(&root, &[])?;
    let paths = |known: bool| -> Vec<PathBuf> {
        let files = status
            .files
            .iter()
            .filter(|file| !known || file.kind != '?');
        let files: BTreeSet<_> = files.map(|file| file.path.clone()).collect();
        files.into_iter().collect()
    };
    Ok(Standing {
        uncommitted: paths(false),
        edited: paths(true),
        branch: status.branch,
        root,
    })
}
