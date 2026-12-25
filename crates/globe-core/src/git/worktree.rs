use super::{
    Repository, Target, Worktree,
    command::{error, git, run, text},
    guard::read_small,
};
use std::{
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

pub(super) struct Checkout {
    pub root: PathBuf,
    pub git_dir: PathBuf,
    pub common: PathBuf,
    subdir: PathBuf,
}

/// The closest potential checkout, including an unreadable or broken marker.
/// Never skip such a marker and run a thread in a containing repository.
pub fn checkout_root(dir: &Path) -> Option<&Path> {
    dir.ancestors()
        .find(|p| match p.join(".git").symlink_metadata() {
            Ok(_) => true,
            Err(e) => e.kind() != std::io::ErrorKind::NotFound,
        })
}

impl Checkout {
    fn find(dir: &Path) -> Result<Option<Self>, String> {
        let dir = canonical(dir)?;
        let Some(marker) = checkout_root(&dir) else {
            return Ok(None);
        };
        let output = git(
            &dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
            ]
            .map(OsStr::new),
        )?;
        let paths = std::str::from_utf8(&output).map_err(|_| "Invalid Git checkout path.")?;
        let paths: Vec<_> = paths.split_terminator('\n').map(Path::new).collect();
        let &[root, git_dir, common] = paths.as_slice() else {
            return Err("Invalid Git checkout paths.".into());
        };
        if marker != root {
            return Err("The project's Git checkout is broken.".into());
        }
        Ok(Some(Self {
            root: root.into(),
            git_dir: git_dir.into(),
            common: common.into(),
            subdir: dir
                .strip_prefix(root)
                .expect("marker is an ancestor")
                .into(),
        }))
    }

    pub fn open(dir: &Path) -> Result<Self, String> {
        Self::find(dir)?.ok_or_else(|| "The Git checkout is missing.".into())
    }
}

fn canonical(dir: &Path) -> Result<PathBuf, String> {
    dir.canonicalize()
        .map_err(|e| format!("Cannot open {}. {e}", dir.display()))
}

fn branch(dir: &Path) -> Result<Option<String>, String> {
    let output = run(dir, &["symbolic-ref", "--quiet", "HEAD"].map(OsStr::new))?;
    match output.status.code() {
        Some(0) => std::str::from_utf8(&output.stdout)
            .ok()
            .and_then(|s| s.trim_end_matches('\n').strip_prefix("refs/heads/"))
            .map(|name| Some(name.to_owned()))
            .ok_or_else(|| "HEAD does not point to a local branch.".into()),
        Some(1) => Ok(None),
        _ => Err(error(&output)),
    }
}

pub(super) fn head(dir: &Path) -> Result<String, String> {
    text(
        dir,
        &["rev-parse", "--verify", "HEAD^{commit}"].map(OsStr::new),
    )
    .map_err(|_| "Git needs a valid HEAD. Make a first commit before starting a thread.".into())
}

fn dirty(dir: &Path) -> Result<bool, String> {
    Ok(!git(
        dir,
        &[
            "status".as_ref(),
            "--porcelain=v1".as_ref(),
            "-z".as_ref(),
            "--untracked-files=normal".as_ref(),
            "--ignore-submodules=none".as_ref(),
        ],
    )?
    .is_empty())
}

pub fn discover(project: &Path) -> Result<Option<Repository>, String> {
    let Some(checkout) = Checkout::find(project)? else {
        return Ok(None);
    };
    Ok(Some(Repository {
        root: checkout.root,
        head: head(project)?,
        branch: branch(project)?,
        branches: text(
            project,
            &[
                "for-each-ref".as_ref(),
                "--format=%(refname:lstrip=2)".as_ref(),
                "refs/heads/".as_ref(),
            ],
        )?
        .lines()
        .map(str::to_owned)
        .collect(),
        dirty: dirty(project)?,
    }))
}

pub fn create(
    project: &Path,
    root: &Path,
    branch_name: &str,
    base: Option<&str>,
) -> Result<Worktree, String> {
    let subdir = Checkout::open(project)?.subdir;
    if !root.is_absolute() || root.is_symlink() {
        return Err("Expected an absolute worktree path without a symlink.".into());
    }
    // worktree add -b can leave a branch behind if the directory is occupied.
    if root.try_exists().map_err(|e| e.to_string())?
        && !root
            .read_dir()
            .is_ok_and(|mut entries| entries.next().is_none())
    {
        return Err("The worktree folder is occupied or inaccessible.".into());
    }
    // --branch can expand @{-1} to a different name.
    if text(
        project,
        &["check-ref-format", "--branch", branch_name].map(OsStr::new),
    )? != branch_name
    {
        return Err("Enter a literal branch name.".into());
    }
    let (base, start) = match base {
        Some(name) => {
            let start = text(
                project,
                &[
                    "show-ref".as_ref(),
                    "--verify".as_ref(),
                    "--hash".as_ref(),
                    format!("refs/heads/{name}").as_ref(),
                ],
            )
            .map_err(|_| "Select an existing local base branch.".to_string())?;
            (Some(name.to_owned()), start)
        }
        None => (branch(project)?, head(project)?),
    };
    if !subdir.as_os_str().is_empty() {
        let mut object = std::ffi::OsString::from(format!("{start}:"));
        object.push(&subdir);
        if text(project, &["cat-file".as_ref(), "-t".as_ref(), &object]).as_deref() != Ok("tree") {
            return Err("The project folder is missing from the selected commit.".into());
        }
    }
    let parent = root.parent().ok_or("Missing worktree parent folder.")?;
    fs::create_dir_all(parent).map_err(|e| format!("Cannot create {}. {e}", parent.display()))?;
    let reference = format!("refs/heads/{branch_name}");
    let taken = git(
        project,
        &["show-ref", "--verify", &reference].map(OsStr::new),
    )
    .is_ok();
    git(
        project,
        &[
            "worktree".as_ref(),
            "add".as_ref(),
            // Its progress would be taken for the reason of a failure.
            "--quiet".as_ref(),
            "--no-track".as_ref(),
            "-b".as_ref(),
            branch_name.as_ref(),
            "--".as_ref(),
            root.as_os_str(),
            start.as_ref(),
        ],
    )
    .inspect_err(|_| {
        // Git makes the branch before the folder, and a branch left behind
        // would fail every later try. This removes it only as Git made it.
        if !taken {
            let _ = git(
                project,
                &["update-ref", "-d", &reference, &start].map(OsStr::new),
            );
        }
    })?;
    let target = Target {
        project: project.to_owned(),
        root: root.to_owned(),
        tree: Worktree {
            branch: branch_name.to_owned(),
            base,
            start,
            subdir,
        },
    };
    validate(&target)?;
    Ok(target.tree)
}

pub(super) fn ancestor(dir: &Path, earlier: &str, later: &str) -> Result<bool, String> {
    let output = run(
        dir,
        &["merge-base", "--is-ancestor", earlier, later].map(OsStr::new),
    )?;
    match output.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(error(&output)),
    }
}

/// Recognize an existing linked checkout without creating or switching branches.
pub fn linked_target(project: &Path, cwd: &Path, expected: Option<&str>) -> Result<Target, String> {
    let checkout = Checkout::open(cwd)?;
    let branch = branch(&checkout.root)?.ok_or("Detached worktree")?;
    if expected.is_some_and(|name| name != branch) {
        return Err("Imported branch has changed.".into());
    }
    let target = Target {
        project: project.to_owned(),
        root: checkout.root,
        tree: Worktree {
            branch,
            base: None,
            start: head(cwd)?,
            subdir: Checkout::open(project)?.subdir,
        },
    };
    let verified = validate(&target)?;
    if verified != cwd && target.root != cwd {
        return Err("Imported folder does not match the project.".into());
    }
    Ok(target)
}

pub(super) fn validate(target: &Target) -> Result<PathBuf, String> {
    let project = Checkout::open(&target.project)?;
    let root = canonical(&target.root)?;
    let worktree = Checkout::open(&root)?;
    let tree = &target.tree;
    if !target.root.is_absolute()
        || target.root.is_symlink()
        || worktree.root != root
        || root == project.root
        || worktree.common != project.common
        || worktree.git_dir == project.git_dir
        || worktree.git_dir.parent() != Some(project.common.join("worktrees").as_path())
        || root.join(".git").is_symlink()
    {
        return Err("This is not a linked worktree of the project.".into());
    }
    let back_link = read_small(&worktree.git_dir.join("gitdir"), 64 * 1024)?
        .and_then(|link| String::from_utf8(link).ok())
        .ok_or("The worktree registration is missing.")?;
    if canonical(&worktree.git_dir.join(back_link.trim_end_matches('\n')))? != root.join(".git") {
        return Err("Git registered this worktree in another folder.".into());
    }
    if branch(&root)?.as_deref() != Some(&tree.branch)
        || branch(&project.root)?.as_deref() == Some(&tree.branch)
        || tree.base.as_ref() == Some(&tree.branch)
    {
        return Err("Switch the worktree back to its thread branch.".into());
    }
    if !matches!(tree.start.len(), 40 | 64)
        || !tree.start.bytes().all(|b| b.is_ascii_hexdigit())
        || !ancestor(&root, &tree.start, "HEAD")?
    {
        return Err("The thread branch no longer contains its starting commit.".into());
    }
    let cwd = root.join(&project.subdir);
    if project.subdir != tree.subdir || !cwd.is_dir() || canonical(&cwd)? != cwd {
        return Err("The thread's project folder is missing or has moved.".into());
    }
    Ok(cwd)
}

fn preflight(root: &Path, current: &str, incoming: &str) -> Result<(), String> {
    if ancestor(root, current, incoming)? {
        return Ok(());
    }
    let result = run(
        root,
        &[
            "merge-tree",
            "--write-tree",
            "--no-messages",
            current,
            incoming,
        ]
        .map(OsStr::new),
    )?;
    if result.status.code() == Some(1) {
        return Err("Merge conflicts detected. Resolve them in the thread before merging.".into());
    }
    if !result.status.success() {
        return Err(error(&result));
    }

    // Unlike a fast-forward, Git's ort merge can overwrite ignored files even
    // with --no-overwrite-ignore. Inspect additions in the proposed tree.
    let merged = std::str::from_utf8(&result.stdout)
        .map_err(|_| "Invalid merge tree.")?
        .trim();
    let added = git(
        root,
        &[
            "diff",
            "--name-only",
            "-z",
            "--diff-filter=A",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            current,
            merged,
            "--",
        ]
        .map(OsStr::new),
    )?;
    for file in added.split(|b| *b == 0).filter(|s| !s.is_empty()) {
        let destination = root.join(OsStr::from_bytes(file));
        let mut path = root.to_owned();
        for part in Path::new(OsStr::from_bytes(file)) {
            path.push(part);
            match path.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Ok(m) if m.is_dir() && path != destination => continue,
                _ => {
                    return Err(format!(
                        "Merge could overwrite {}. Move it first.",
                        path.display()
                    ));
                }
            }
        }
    }
    Ok(())
}

fn clean_head(dir: &Path, expected: &str) -> Result<String, String> {
    if branch(dir)?.as_deref() != Some(expected) {
        return Err(format!(
            "Check out {expected} in {} before merging.",
            dir.display()
        ));
    }
    if dirty(dir)? {
        return Err(format!(
            "Commit or stash changes on {expected} before merging."
        ));
    }
    head(dir)
}

pub fn merge(target: &Target, reviewed: &str) -> Result<(), String> {
    let base = target
        .tree
        .base
        .as_deref()
        .ok_or("This thread started from a detached HEAD.")?;
    let original = Checkout::open(&target.project)?;
    // Serialize only merges into this checkout. Closing the directory releases the lock.
    let lock = fs::File::open(&original.git_dir).map_err(|e| e.to_string())?;
    lock.lock()
        .map_err(|e| format!("Cannot lock the project for merge. {e}"))?;
    validate(target)?;
    let root = &original.root;
    let current = clean_head(root, base)?;
    let incoming = clean_head(&target.root, &target.tree.branch)?;
    if incoming != reviewed {
        return Err("Thread commits changed. Review the updated diff before merging.".into());
    }
    if !ancestor(root, &target.tree.start, &current)? {
        return Err("The base branch no longer contains the starting commit.".into());
    }
    preflight(root, &current, &incoming)?;
    if clean_head(&target.root, &target.tree.branch)? != incoming
        || clean_head(root, base)? != current
    {
        return Err("A branch changed during the merge check. Try again.".into());
    }
    git(
        root,
        &[
            "merge".as_ref(),
            "--ff".as_ref(),
            "--commit".as_ref(),
            "--no-squash".as_ref(),
            "--no-edit".as_ref(),
            "--no-autostash".as_ref(),
            "--no-overwrite-ignore".as_ref(),
            "-m".as_ref(),
            format!("Merge branch '{}'", target.tree.branch).as_ref(),
            incoming.as_ref(),
        ],
    )
    .map_err(|e| {
        format!("{e}\nCheck git status in the original project. Finish or abort any pending merge.")
    })?;
    Ok(())
}
