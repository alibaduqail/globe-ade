//! Restore a checkpoint as unstaged edits. Neither the branch nor the index
//! moves. Only a clean linked worktree with the reviewed files can be edited.
use super::{
    Kept, Stop, Target, Workspace, checkout_root,
    command::{bounded, saved, succeeded},
    keep::{Image, PATIENCE, scope},
    validate,
    worktree::{Place, lock_now, refuse_unfinished},
};
use crate::workspace_files::edit::{self, Saved, Snapshot};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

pub struct Review {
    pub paths: Vec<String>,
    pub receipt: [u8; 32],
}

const CHANGED: &str =
    "The worktree, its index or a reviewed file changed. Review the prompt again.";
const UNSAFE: &str = "Only edits to existing tracked text files can be restored.";
const DIRTY: &str = "File restore needs a clean worktree with no staged or untracked files.";
const MAX_FILES: usize = 12;

struct Edit {
    path: String,
    root: PathBuf,
    parent: PathBuf,
    current: Snapshot,
    earlier: String,
}

impl Edit {
    fn owned(&self) -> bool {
        checkout_root(&self.parent) == Some(self.root.as_path())
    }
}

struct Prepared {
    target: Target,
    _lock: Option<std::fs::File>,
    edits: Vec<Edit>,
    index_file: PathBuf,
    index: [u8; 32],
}

fn git(root: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    let output = bounded(&mut saved(root, &args, None), "Git", PATIENCE)?;
    succeeded(output, &args)
}

fn stamp(path: &Path) -> Result<[u8; 32], String> {
    let meta = path.symlink_metadata().map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(UNSAFE.into());
    }
    let mut digest = Sha256::new();
    for n in [
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mode() as u64,
        meta.ctime() as u64,
        meta.ctime_nsec() as u64,
    ] {
        digest.update(n.to_le_bytes());
    }
    Ok(digest.finalize().into())
}

pub(super) fn index_path(root: &Path) -> Result<PathBuf, String> {
    let path = git(root, &["rev-parse", "--git-path", "index"])?;
    let path = std::str::from_utf8(&path)
        .map_err(|_| UNSAFE)?
        .trim_end_matches('\n');
    Ok(root.join(path))
}

fn index(file: &Path) -> Result<[u8; 32], String> {
    if !matches!(file.with_extension("lock").symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    {
        return Err("Git’s index is locked. Finish the Git operation first.".into());
    }
    stamp(file)
}

fn editable(snapshot: &Snapshot, earlier: &[u8]) -> Result<String, String> {
    let raw = std::str::from_utf8(earlier).map_err(|_| UNSAFE)?;
    let edit = raw.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    if raw.contains('\r') != snapshot.raw().contains('\r')
        || snapshot.encoded(&edit).as_deref().ok() != Some(raw)
    {
        return Err(UNSAFE.into());
    }
    Ok(edit)
}

#[derive(Default)]
struct Plan {
    repos: Vec<Prepared>,
    receipt: Sha256,
    bytes: usize,
    paths: Vec<String>,
}

impl Plan {
    fn current(&self) -> bool {
        self.repos.iter().all(|repo| {
            index(&repo.index_file).is_ok_and(|now| now == repo.index)
                && repo.edits.iter().all(Edit::owned)
        })
    }
}

fn prepare(target: &Target, before: &Kept, after: &Kept, apply: bool) -> Result<Plan, String> {
    let mut plan = Plan::default();
    for pair in before.pairs(after, target, &Stop::default())? {
        prepare_one(&mut plan, pair, &before.repositories, apply)?;
    }
    if plan.paths.is_empty() {
        return Err("The checkpoint matches the current files.".into());
    }
    if !plan.current() {
        return Err(CHANGED.into());
    }
    Ok(plan)
}

impl Kept {
    /// Check every managed checkout without taking a write lock or restoring files.
    pub fn verify_clean_checkout(&self, target: &Target) -> Result<&str, String> {
        let stop = Stop::default();
        let mut indexes = Vec::new();
        for pair in self.pairs(self, target, &stop)? {
            let (_, _, original) = clean_checkout(&pair, &self.repositories)?;
            indexes.push(original);
        }
        // A sibling may have moved during a status scan. Rediscover the exact
        // same paths in checkpoint order before accepting the whole set.
        for (pair, original) in self.pairs(self, target, &stop)?.into_iter().zip(indexes) {
            let target = &pair.target;
            let place = validate(target)?;
            let file = index_path(&place.root)?;
            if place.cwd != place.root.join(&target.tree.subdir)
                || place.subfolder_id()? != pair.after.subfolder
                || place.head()? != pair.after.head
                || index(&file)? != original
                || pair.after.identity.as_ref()
                    != Some(&scope::Identity::read(target, &file, place.branch)?)
            {
                return Err(CHANGED.into());
            }
        }
        Ok(&self.primary.head)
    }
}

fn clean_checkout(
    pair: &scope::Pair<'_>,
    children: &BTreeMap<String, Image>,
) -> Result<(Place, PathBuf, [u8; 32]), String> {
    let scope::Pair {
        target,
        before,
        after,
        prefix,
    } = pair;

    let place = validate(target).map_err(|e| e.to_string())?;
    let root = &place.root;
    let branch = place.on_branch()?;
    if branch != target.tree.branch
        || place.head()? != after.head
        || place.cwd != root.join(&target.tree.subdir)
    {
        return Err(CHANGED.into());
    }
    refuse_unfinished(root)?;
    let index_file = index_path(root)?;
    let identity = scope::Identity::read(target, &index_file, place.branch.clone())?;
    if before.identity.as_ref() != Some(&identity) || after.identity.as_ref() != Some(&identity) {
        return Err(scope::CHANGED.into());
    }
    let original = index(&index_file)?;
    let status = [
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignore-submodules=none",
    ]
    .map(OsStr::new);
    let clean = succeeded(super::repositories::inspect(root, &status)?, &status)?;
    let flags = git(root, &["ls-files", "-v", "-z"])?;
    if clean.split(|&b| b == 0).any(|entry| {
        !entry.is_empty()
            && !(prefix.is_empty()
                && entry
                    .strip_prefix(b"?? ")
                    .is_some_and(|name| scope::child(children, target, name)))
    }) || flags
        .split(|&b| b == 0)
        .any(|path| !path.is_empty() && !path.starts_with(b"H "))
    {
        return Err(DIRTY.into());
    }
    verify_tree(root, after)?;
    Ok((place, index_file, original))
}

fn verify_tree<'a>(root: &Path, image: &'a Image) -> Result<&'a str, String> {
    let tree = image.clean_tree()?;
    let actual = git(root, &["rev-parse", &format!("{}^{{tree}}", image.head)])?;
    if actual.strip_suffix(b"\n") != Some(tree.as_bytes()) {
        return Err(CHANGED.into());
    }
    Ok(tree)
}

fn prepare_one(
    plan: &mut Plan,
    pair: scope::Pair<'_>,
    children: &BTreeMap<String, Image>,
    apply: bool,
) -> Result<(), String> {
    let lock = apply.then(|| lock_now(&pair.target.root)).transpose()?;
    let (place, index_file, original) = clean_checkout(&pair, children)?;
    let scope::Pair {
        ref target,
        before,
        after,
        prefix,
    } = pair;
    let root = &place.root;
    let branch = place.on_branch()?;
    let (from, to) = (verify_tree(root, before)?, after.clean_tree()?);
    git(
        root,
        &["merge-base", "--is-ancestor", &before.head, &after.head],
    )?;
    let raw = git(
        root,
        &[
            "diff-tree",
            "--raw",
            "--no-renames",
            "--no-abbrev",
            "-r",
            "-z",
            from,
            to,
        ],
    )?;
    let mut rows = raw.split(|&b| b == 0).filter(|part| !part.is_empty());
    let mut edits = Vec::new();
    let receipt = &mut plan.receipt;
    receipt.update(prefix.as_bytes());
    receipt.update(original);
    receipt.update(place.cwd.as_os_str().as_encoded_bytes());
    receipt.update(branch);
    receipt.update(&before.head);
    receipt.update(&after.head);
    receipt.update(&raw);

    while let Some(row) = rows.next() {
        let header = std::str::from_utf8(row).map_err(|_| UNSAFE)?;
        let fields: Vec<_> = header.split(' ').collect();
        let [old_mode, new_mode, old, new, "M"] = fields.as_slice() else {
            return Err(UNSAFE.into());
        };
        if !matches!(*new_mode, "100644" | "100755")
            || old_mode.strip_prefix(':') != Some(*new_mode)
        {
            return Err(UNSAFE.into());
        }
        let name = std::str::from_utf8(rows.next().ok_or(UNSAFE)?).map_err(|_| UNSAFE)?;
        let path = Path::new(name)
            .strip_prefix(&target.tree.subdir)
            .map_err(|_| "The checkpoint includes files outside this project.")?
            .to_str()
            .ok_or(UNSAFE)?;
        if path.is_empty()
            || path.len() > 160
            || path.contains(|c: char| {
                c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
            })
        {
            return Err(UNSAFE.into());
        }
        if plan.paths.len() >= MAX_FILES {
            return Err("There are too many files to restore safely.".into());
        }
        let parent = place.cwd.join(path).parent().ok_or(UNSAFE)?.to_owned();
        if checkout_root(&parent) != Some(root) {
            return Err(CHANGED.into());
        }
        let current = edit::read(&Workspace::from(target), &place.cwd, Path::new(path))?;
        receipt.update(stamp(&place.cwd.join(path))?);
        if current.raw().as_bytes() != git(root, &["cat-file", "blob", new])? {
            return Err(CHANGED.into());
        }
        let earlier = editable(&current, &git(root, &["cat-file", "blob", old])?)?;
        plan.bytes += current.raw().len() + earlier.len();
        if plan.bytes > 8 * 1024 * 1024 {
            return Err("The reviewed files are too large to restore safely.".into());
        }
        plan.paths.push(if prefix.is_empty() {
            path.to_owned()
        } else {
            format!("{prefix}/{path}")
        });
        edits.push(Edit {
            path: path.to_owned(),
            root: root.clone(),
            parent,
            current,
            earlier,
        });
    }
    plan.repos.push(Prepared {
        target: target.clone(),
        _lock: lock,
        edits,
        index_file,
        index: original,
    });
    Ok(())
}

pub fn review(target: &Target, before: &Kept, after: &Kept) -> Result<Review, String> {
    let plan = prepare(target, before, after, false)?;
    Ok(Review {
        paths: plan.paths,
        receipt: plan.receipt.finalize().into(),
    })
}

fn write(snapshot: &Snapshot, text: &str, current: impl Fn() -> bool) -> Result<Snapshot, String> {
    match snapshot.save(text, current)? {
        Saved::Written(now) => Ok(now),
        Saved::Changed(_) => Err(CHANGED.into()),
    }
}

pub fn restore(
    target: &Target,
    before: &Kept,
    after: &Kept,
    receipt: &[u8; 32],
    permitted: impl Fn() -> Result<(), String>,
    persist: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    let plan = prepare(target, before, after, true)?;
    if plan.receipt.clone().finalize().as_slice() != receipt {
        return Err(CHANGED.into());
    }
    permitted()?;
    let mut written = Vec::new();
    let current = || plan.current();
    let result = (|| {
        for repo in &plan.repos {
            for edit in &repo.edits {
                let now = write(&edit.current, &edit.earlier, current)?;
                written.push((&repo.target, edit, now));
            }
        }
        for (target, edit, now) in &written {
            let place = validate(target)?;
            if edit::read(&Workspace::from(*target), &place.cwd, Path::new(&edit.path))? != *now {
                return Err(CHANGED.to_owned());
            }
        }
        if !current() {
            return Err(CHANGED.to_owned());
        }
        permitted()?;
        persist()
    })();
    if let Err(error) = result {
        let mut check = Vec::new();
        for (_, edit, now) in written.iter().rev() {
            if write(now, edit.current.text(), || edit.owned()).is_err() {
                check.push(edit.path.as_str());
            }
        }
        if !check.is_empty() {
            return Err(format!(
                "{error} Some files changed during restore. Review {} before continuing.",
                check.join(", ")
            ));
        }
        return Err(error);
    }
    Ok(())
}
