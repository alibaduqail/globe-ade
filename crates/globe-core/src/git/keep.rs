//! Keeps how a thread's copy was before a prompt, so that the user can go back to
//! it in a new thread.
//!
//! Git holds the files, under a ref that belongs to the copy alone. Such a ref is in
//! no list of branches, isn't pushed, and goes away with the copy.
use super::{
    Stop, Target, Worktree,
    command::{git, git_long, text, with_index},
    worktree::{from_kept, validate},
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::OsStr,
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

#[cfg(test)]
mod tests;

/// New files that Git doesn't know can be anything that the agent downloaded or
/// built. More than this isn't kept, because each prompt would copy it.
const MOST_BYTES: u64 = 64 * 1024 * 1024;
const MOST_FILES: usize = 5_000;

/// How a copy was: the commit it was on, and one that holds its files. They are the
/// same if nothing was uncommitted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    head: String,
    files: String,
}

/// Writes down every file that Git would commit. It changes no file, no branch and
/// nothing about what is staged. `name` is one for each prompt.
pub fn keep(target: &Target, name: &str) -> Result<Kept, String> {
    let place = validate(target).map_err(|why| why.to_string())?;
    let (root, head) = (&place.root, place.head()?);
    let new = git(
        root,
        &["ls-files", "--others", "--exclude-standard", "-z"].map(OsStr::new),
    )?;
    small_enough(root, &new)?;
    let index = text(root, &["rev-parse", "--git-path", "index"].map(OsStr::new))?;
    // A copy of the real one, so that Git reads only the files that changed. It is
    // beside the real one, in the folder that Git has for this worktree.
    let index = root.join(index);
    let copy = Copy::of(&index)?;
    let step = |args: &[&str]| -> Result<String, String> {
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        with_index(root, &args, &copy.0)
    };
    step(&["add", "--all", "--", "."])?;
    let tree = step(&["write-tree"])?;
    let files = if tree == step(&["rev-parse", &format!("{head}^{{tree}}")])? {
        head.clone()
    } else {
        step(&["commit-tree", &tree, "-p", &head, "-m", "Before a prompt"])?
    };
    step(&["update-ref", &format!("refs/worktree/globe/{name}"), &files])?;
    Ok(Kept { head, files })
}

/// An index that is gone again when this is.
struct Copy(PathBuf);

impl Copy {
    fn of(index: &Path) -> Result<Self, String> {
        let copy = Self(index.with_file_name(format!("globe-index-{}", std::process::id())));
        fs::copy(index, &copy.0).map_err(|e| e.to_string())?;
        Ok(copy)
    }
}

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
        // Git leaves this one if it is stopped.
        let _ = fs::remove_file(self.0.with_extension("lock"));
    }
}

fn small_enough(root: &Path, names: &[u8]) -> Result<(), String> {
    let names = names.split(|b| *b == 0).filter(|name| !name.is_empty());
    let (mut files, mut bytes) = (0, 0);
    for name in names {
        files += 1;
        let path = root.join(OsStr::from_bytes(name));
        bytes += path.symlink_metadata().map_or(0, |file| file.len());
        if files > MOST_FILES || bytes > MOST_BYTES {
            return Err("There are too many new files to keep.".into());
        }
    }
    Ok(())
}

/// Makes the folder of a new thread as the copy of `old` was then, on a new branch.
/// What wasn't committed is there again and still isn't.
pub fn create_from(
    old: &Target,
    kept: &Kept,
    root: &Path,
    branch: &str,
    stop: &Stop,
) -> Result<Worktree, String> {
    let known = |commit: &str| {
        let object = format!("{commit}^{{commit}}");
        text(&old.project, &["cat-file", "-e", &object].map(OsStr::new)).is_ok()
    };
    if !known(&kept.head) || !known(&kept.files) {
        return Err("Git no longer has the files as they were then.".into());
    }
    let tree = from_kept(old, root, branch, &kept.head, stop)?;
    if kept.files != kept.head {
        let source = format!("--source={}", kept.files);
        let args = ["restore", &source, "--worktree", "--", "."].map(OsStr::new);
        git_long(root, &args, stop)?;
    }
    Ok(tree)
}
