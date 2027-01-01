use super::{Fault, files, local::Git, writes::Target};
use crate::projection;
use globe_core::{
    git::{self, Stop, Workspace},
    runtime::repositories::{Approval, SharedRepository},
    workspace_files::{open_physical_root, open_relative},
};
use globe_engine::engine::{Engine, Space};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const MAX_INDEX: usize = 32 << 20;
const MAX_DATA: usize = 16 << 20;
const MAX_PATHS: usize = 512;

pub(super) fn relative(path: &str) -> bool {
    path.len() <= 4096
        && !path.starts_with(':')
        && !path.contains(['\\', '*', '[', '?'])
        && !path.chars().any(char::is_control)
        && path.as_bytes().get(1) != Some(&b':')
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"))
}

pub(super) fn select(
    engine: &Engine,
    space: &Space,
    target: &Target,
    stop: &Stop,
) -> Result<(Workspace, bool), Fault> {
    if target
        .project_id
        .as_ref()
        .is_some_and(|id| *id != space.id())
    {
        return Err(Fault::Denied);
    }
    let (workspace, owner, write) = if let Some(repository) = &target.repository_id {
        if target.project_id.is_none()
            || target.thread_id.is_none()
            || stop.stopped()
            || !engine.spaces().contains(space)
        {
            return Err(Fault::Denied);
        }
        let archive = engine.archive().ok_or(Fault::Denied)?;
        let grant = SharedRepository::resolve(archive.root(), &space.root, repository)
            .filter(|g| g.approval.path().to_str() == Some(&target.cwd))
            .ok_or(Fault::Denied)?;
        let workspace = Workspace::repository(grant.approval.path()).map_err(|_| Fault::Stale)?;
        if Approval::new(&space.root, &workspace).as_ref() != Ok(&grant.approval) {
            return Err(Fault::Stale);
        }
        (workspace, None, grant.write)
    } else {
        let (workspace, owner) = files::select(engine, space, &target.cwd, stop)?;
        (workspace, owner, true)
    };
    if let Some(id) = target.thread_id.as_deref() {
        if let Some(owner) = owner {
            if owner.id() != id {
                return Err(Fault::Denied);
            }
        } else if !engine
            .thread(id)
            .and_then(|handle| {
                handle.read_open(|thread| {
                    projection::visible(thread, space) && thread.target().is_none()
                })
            })
            .unwrap_or(false)
        {
            return Err(Fault::Denied);
        }
    }
    Ok((workspace, write))
}

fn identity(file: &File) -> Result<(u64, u64), Fault> {
    file.metadata()
        .map(|m| (m.dev(), m.ino()))
        .map_err(|_| Fault::Stale)
}

pub(super) struct Checkout {
    workspace: Workspace,
    identity: git::CheckoutIdentity,
    pub root: PathBuf,
    pub folder: File,
    pub admin: File,
    pub git_dir: PathBuf,
}

impl Checkout {
    pub fn open(
        engine: &Engine,
        space: &Space,
        target: &Target,
        stop: &Stop,
    ) -> Result<Self, Fault> {
        let (workspace, true) = select(engine, space, target, stop)? else {
            return Err(Fault::Denied);
        };
        let root = workspace.check().map_err(|_| Fault::Stale)?.into_path();
        if !root.is_absolute() || root.iter().any(|p| p.eq_ignore_ascii_case(".git")) {
            return Err(Fault::Denied);
        }
        let folder = open_physical_root(&root).map_err(|_| Fault::Stale)?;
        let common = if matches!(workspace, Workspace::Repository(_)) {
            root.join(".git")
        } else {
            space.root.join(".git")
        };
        open_physical_root(&common).map_err(|_| Fault::Denied)?;
        let git = Git::checked(&root, stop)?;
        let paths = git.run(
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-dir",
                "--git-common-dir",
            ],
            false,
        )?;
        let mut names = paths.lines();
        if names.next().map(Path::new) != Some(root.as_path()) {
            return Err(Fault::Denied);
        }
        let git_dir = PathBuf::from(names.next().ok_or(Fault::Unavailable)?);
        if names.next().map(Path::new) != Some(common.as_path()) || names.next().is_some() {
            return Err(Fault::Denied);
        }
        match &workspace {
            Workspace::Project(_) | Workspace::Repository(_) if git_dir == common => {}
            Workspace::Worktree(target)
                if target.tree.subdir.as_os_str().is_empty()
                    && git_dir.parent() == Some(common.join("worktrees").as_path()) => {}
            _ => return Err(Fault::Denied),
        }
        let admin = open_physical_root(&git_dir).map_err(|_| Fault::Stale)?;
        let identity = git::checkout_identity(&root)
            .map_err(|_| Fault::Stale)?
            .ok_or(Fault::Stale)?;
        Ok(Self {
            workspace,
            root,
            folder,
            git_dir,
            admin,
            identity,
        })
    }

    pub fn verify(
        &self,
        engine: &Engine,
        space: &Space,
        target: &Target,
        stop: &Stop,
    ) -> Result<(), Fault> {
        if select(engine, space, target, stop)? != (self.workspace.clone(), true)
            || self
                .workspace
                .check()
                .map_err(|_| Fault::Stale)?
                .into_path()
                != self.root
            || identity(&open_physical_root(&self.root).map_err(|_| Fault::Stale)?)?
                != identity(&self.folder)?
            || identity(&open_physical_root(&self.git_dir).map_err(|_| Fault::Stale)?)?
                != identity(&self.admin)?
            || git::checkout_identity(&self.root)
                .map_err(|_| Fault::Stale)?
                .as_ref()
                != Some(&self.identity)
        {
            return Err(Fault::Stale);
        }
        Ok(())
    }

    fn index(&self) -> Result<Option<Vec<u8>>, Fault> {
        match open_relative(&self.admin, Path::new("index")) {
            Ok(file) => bounded(file, MAX_INDEX).map(Some),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(Fault::Unsupported),
        }
    }

    pub fn review(&self, stop: &Stop) -> Result<Review, Fault> {
        for marker in [
            "MERGE_HEAD",
            "CHERRY_PICK_HEAD",
            "REVERT_HEAD",
            "rebase-merge",
            "rebase-apply",
            "sequencer",
            "BISECT_LOG",
        ] {
            if !matches!(self.git_dir.join(marker).symlink_metadata(),Err(error) if error.kind()==io::ErrorKind::NotFound)
            {
                return Err(Fault::Busy);
            }
        }
        let git = Git::checked(&self.root, stop)?;
        let index = self.index()?;
        let status = git.run(
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "-z",
                "--no-renames",
                "--ignore-submodules=all",
                "--untracked-files=all",
                "--",
                ".",
            ],
            false,
        )?;
        let mut branch = None;
        let mut head = None;
        let mut entries = BTreeMap::new();
        let mut remaining = MAX_DATA;
        let mut digest = Sha256::new();
        for (dev, ino) in [identity(&self.folder)?, identity(&self.admin)?] {
            digest.update(dev.to_le_bytes());
            digest.update(ino.to_le_bytes());
        }
        digest.update(Sha256::digest(index.as_deref().unwrap_or_default()));
        digest.update(status.as_bytes());
        for line in status.split_terminator('\0') {
            if line.starts_with("# ") {
                if let Some(value) = line.strip_prefix("# branch.head ") {
                    branch = Some(value)
                }
                if let Some(value) = line.strip_prefix("# branch.oid ") {
                    head = Some(value)
                }
                continue;
            }
            let (path, staged, working) = if let Some(path) = line.strip_prefix("? ") {
                (path, false, true)
            } else {
                let parts: Vec<_> = line.splitn(9, ' ').collect();
                let ["1", xy, "N...", old, index, disk, _, _, path] = parts.as_slice() else {
                    return Err(Fault::Unsupported);
                };
                if [old, index, disk]
                    .iter()
                    .any(|mode| !matches!(**mode, "100644" | "100755" | "000000"))
                {
                    return Err(Fault::Unsupported);
                }
                let &[x, y] = xy.as_bytes() else {
                    return Err(Fault::Unsupported);
                };
                if !matches!(x, b'.' | b'A' | b'M' | b'D') || !matches!(y, b'.' | b'M' | b'D') {
                    return Err(Fault::Unsupported);
                }
                (*path, x != b'.', y != b'.')
            };
            if entries.len() >= MAX_PATHS || !relative(path) {
                return Err(Fault::Unsupported);
            }
            let mut executable = false;
            let disk = match open_relative(&self.folder, Path::new(path)) {
                Ok(file) => {
                    let mode = file.metadata().map_err(|_| Fault::Stale)?.mode() & 0o111;
                    executable = mode & 0o100 != 0;
                    let bytes = bounded(file, remaining)?;
                    remaining -= bytes.len();
                    digest.update(mode.to_le_bytes());
                    digest.update(Sha256::digest(&bytes));
                    Some(bytes)
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    digest.update([0xff]);
                    None
                }
                Err(_) => return Err(Fault::Unsupported),
            };
            if entries
                .insert(
                    path.to_owned(),
                    Entry {
                        staged,
                        working,
                        disk,
                        executable,
                        untracked: line.starts_with("? "),
                    },
                )
                .is_some()
            {
                return Err(Fault::Unsupported);
            }
        }
        let branch = branch
            .filter(|b| *b != "(detached)")
            .ok_or(Fault::Unsupported)?
            .to_owned();
        let oid =
            |id: &str| matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit());
        let (head, base) = match head {
            Some("(initial)") => (
                None,
                git.run(&["hash-object", "-t", "tree", "--stdin"], false)?,
            ),
            Some(id) if index.is_some() && oid(id) => (
                Some(id.to_owned()),
                git.run(&["rev-parse", &format!("{id}^{{tree}}")], false)?,
            ),
            _ => return Err(Fault::Unsupported),
        };
        let base = base.trim_end().to_owned();
        if !oid(&base) {
            return Err(Fault::Unavailable);
        }
        use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
        let revision = BASE64_URL_SAFE_NO_PAD.encode(digest.finalize());
        if self.index()? != index {
            return Err(Fault::Stale);
        }
        Ok(Review {
            branch,
            head,
            base,
            index,
            revision,
            entries,
        })
    }
}

fn bounded(file: File, limit: usize) -> Result<Vec<u8>, Fault> {
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Fault::Stale)?;
    if bytes.len() > limit {
        return Err(Fault::Unsupported);
    }
    Ok(bytes)
}

pub(super) struct Review {
    pub branch: String,
    pub head: Option<String>,
    pub base: String,
    pub index: Option<Vec<u8>>,
    pub revision: String,
    pub entries: BTreeMap<String, Entry>,
}
pub(super) struct Entry {
    pub executable: bool,
    pub staged: bool,
    pub working: bool,
    pub disk: Option<Vec<u8>>,
    untracked: bool,
}

impl Review {
    pub fn include_index(&self, status: &mut Value) -> Result<(), Fault> {
        if status["headSha"].as_str() != self.head.as_deref() || status["refName"] != self.branch {
            return Err(Fault::Stale);
        }
        let tree = &mut status["workingTree"];
        let files = tree["files"].as_array_mut().ok_or(Fault::Stale)?;
        let mut present = std::collections::BTreeSet::new();
        for file in files.iter() {
            let path = file["path"].as_str().ok_or(Fault::Stale)?;
            let Some((path, _)) = self.entries.get_key_value(path) else {
                return Err(Fault::Stale);
            };
            present.insert(path);
        }
        for (path, entry) in &self.entries {
            if present.contains(path) {
                continue;
            }
            // A file can have staged and working edits that cancel out against HEAD.
            // It still needs a row so the user can unstage the intermediate version.
            let mut lines = 0;
            if entry.untracked
                && let Some(bytes) = &entry.disk
                && !bytes.contains(&0)
            {
                lines = bytes.split_inclusive(|b| *b == b'\n').count();
            }
            files.push(json!({"path":path,"insertions":lines,"deletions":0}));
        }
        files.sort_unstable_by(|a, b| a["path"].as_str().cmp(&b["path"].as_str()));
        let added = files
            .iter()
            .map(|file| file["insertions"].as_u64().unwrap_or_default())
            .sum::<u64>();
        tree["insertions"] = json!(added);
        tree["fileCount"] = json!(self.entries.len());
        tree["filesDigest"] = json!(self.revision);
        status["hasWorkingTreeChanges"] = json!(!self.entries.is_empty());
        status["orbitIndex"] = self.summary();
        Ok(())
    }

    fn summary(&self) -> Value {
        let staged: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| e.staged)
            .map(|(p, _)| p)
            .collect();
        let unstaged: Vec<_> = self
            .entries
            .iter()
            .filter(|(_, e)| e.working)
            .map(|(p, _)| p)
            .collect();
        json!({"revision":self.revision,"staged":staged,"unstaged":unstaged})
    }

    pub fn preview(
        &self,
        checkout: &Checkout,
        stop: &Stop,
        include_working: bool,
    ) -> Result<Value, Fault> {
        let git = Git::checked(&checkout.root, stop)?;
        let patch = git.run(
            &[
                "diff",
                "--cached",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--ignore-submodules=none",
                &self.base,
                "--",
                ".",
            ],
            false,
        )?;
        if patch.len() > globe_core::git::DIFF_PREVIEW_BYTES || checkout.index()? != self.index {
            return Err(Fault::Stale);
        }
        let mut result = self.summary();
        result["cwd"] = json!(checkout.workspace.path());
        result["branch"] = json!(self.branch);
        result["headSha"] = json!(self.head);
        result["stagedPatch"] = json!(patch);
        // A Git grant alone covers only the index. An additional file grant
        // lets the reviewer compare tracked working files to that index.
        // Never include the contents of untracked or ignored files.
        if include_working && self.entries.values().any(|entry| entry.working) {
            let working = git.run(
                &[
                    "diff",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--ignore-submodules=all",
                    "--",
                    ".",
                ],
                false,
            );
            if checkout.review(stop)?.revision != self.revision {
                return Err(Fault::Stale);
            }
            // An oversized or non-text working diff must not block a staged review.
            result["workingPatch"] = json!(
                working
                    .ok()
                    .filter(|s| s.len() <= globe_core::git::DIFF_PREVIEW_BYTES)
            );
        }
        Ok(result)
    }
}
