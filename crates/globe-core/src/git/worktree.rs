use super::{
    Area, Change, Changes, Checked, Repository, Stop, Target, Unusable, Workspace, Worktree,
    changes::status,
    command::{LONG, Store, TRIES, error, git, git_long, git_with, met_half_made, run, text},
    guard::read_small,
    keep::Kept,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    ffi::OsStr,
    fs,
    io::{Read, Write},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub mod external;
mod remote;
mod sparse;
use remote::RemoteHandoff;
pub use sparse::SparseCheckout;

#[cfg(test)]
mod tests;

#[derive(PartialEq, Eq)]
pub(super) struct Checkout {
    pub root: PathBuf,
    pub(super) git_dir: PathBuf,
    pub(super) common: PathBuf,
    subdir: PathBuf,
    /// Nothing before the first commit.
    pub(super) head: Option<String>,
    branch: Option<String>,
}

/// A repository picker must not follow a renamed folder or fall through to
/// the containing repository when a child loses its .git marker.
#[derive(Debug, PartialEq, Eq)]
pub struct RepositoryScope {
    pub(super) root: PathBuf,
    folder: (u64, u64),
    admin: (u64, u64),
    linked: Option<Box<LinkedScope>>,
}

#[derive(Debug, PartialEq, Eq)]
struct LinkedScope {
    outer: Target,
    source: super::Workspace,
    child: Target,
    admin: PathBuf,
}

impl RepositoryScope {
    pub(crate) fn pinned(root: PathBuf, folder: (u64, u64), admin: (u64, u64)) -> Self {
        Self {
            root,
            folder,
            admin,
            linked: None,
        }
    }

    pub(super) fn open(root: &Path) -> Result<Self, String> {
        Self::resolve(root).map(|(scope, _)| scope)
    }

    fn identity(path: &Path) -> Result<(u64, u64), String> {
        let stale = "The selected repository changed. Refresh Repositories and select it again.";
        let info = path.symlink_metadata().map_err(|_| stale)?;
        info.is_dir()
            .then(|| (info.dev(), info.ino()))
            .ok_or_else(|| stale.into())
    }

    pub(super) fn nested(
        outer: &Target,
        source: super::Workspace,
        child: Target,
    ) -> Result<Self, String> {
        let admin = canonical(&Checkout::open(&child.root)?.git_dir)?;
        Ok(Self {
            root: child.root.clone(),
            folder: Self::identity(&child.root)?,
            admin: Self::identity(&admin)?,
            linked: Some(Box::new(LinkedScope {
                outer: outer.clone(),
                source,
                child,
                admin,
            })),
        })
    }

    fn resolve(root: &Path) -> Result<(Self, Checkout), String> {
        let stale = "The selected repository changed. Refresh Repositories and select it again.";
        let marker = root.join(".git");
        let kind = marker.symlink_metadata().map_err(|_| stale)?;
        if !(kind.is_dir() || kind.is_file() && kind.len() <= 1 << 20) || canonical(root)? != root {
            return Err(stale.into());
        }
        let checkout = Checkout::open(root)?;
        if checkout.root != root || checkout.git_dir != checkout.common {
            return Err(stale.into());
        }
        let admin = canonical(&checkout.git_dir)?;
        if kind.is_dir() {
            if admin != marker {
                return Err(stale.into());
            }
        } else {
            // A gitfile is allowed only for a checked-out submodule. Linked
            // worktrees belong to their own threads and carry a common dir.
            let owner = root.parent().and_then(checkout_root).ok_or(stale)?;
            let parent = Checkout::open(owner)?;
            let modules = canonical(&parent.git_dir)?.join("modules");
            let path = root.strip_prefix(owner).map_err(|_| stale)?;
            if !admin.starts_with(&modules) {
                return Err(stale.into());
            }
            let index = git(
                owner,
                &[
                    "ls-files".as_ref(),
                    "--stage".as_ref(),
                    "-z".as_ref(),
                    "--".as_ref(),
                    path.as_os_str(),
                ],
            )?;
            let mut fields = index.splitn(2, |byte| *byte == b'\t');
            if !fields
                .next()
                .is_some_and(|head| head.starts_with(b"160000 ") && head.ends_with(b" 0"))
                || fields.next().and_then(|name| name.strip_suffix(b"\0"))
                    != Some(path.as_os_str().as_bytes())
            {
                return Err(stale.into());
            }
        }
        Ok((
            Self::pinned(
                root.to_owned(),
                Self::identity(root)?,
                Self::identity(&admin)?,
            ),
            checkout,
        ))
    }

    pub(super) fn place(&self) -> Result<Place, String> {
        if let Some(link) = &self.linked {
            let outer = validate(&link.outer)?;
            if outer.cwd != link.outer.root.join(&link.outer.tree.subdir)
                || canonical(&self.root)? != self.root
                || Self::identity(&self.root)? != self.folder
                || Self::identity(&link.admin)? != self.admin
            {
                return Err("The nested checkout was replaced. Refresh Repositories.".into());
            }
            link.outer.companion_at(&self.root)?;
            link.source.check()?;
            return validate(&link.child).map_err(String::from);
        }
        let (now, checkout) = Self::resolve(&self.root)?;
        if now != *self {
            return Err("The selected repository was replaced. Refresh Repositories.".into());
        }
        Ok(Place {
            root: checkout.root,
            cwd: self.root.clone(),
            branch: checkout.branch,
            head: checkout.head,
        })
    }
}

/// Compare the checkout, branch and commit across a long-lived edit. An unborn
/// branch has no commit, a detached commit has no branch and a plain folder
/// has no checkout. None of these require a status scan.
#[derive(PartialEq, Eq)]
pub struct CheckoutIdentity {
    checkout: Checkout,
    directory: (u64, u64),
}

pub fn checkout_identity(dir: &Path) -> Result<Option<CheckoutIdentity>, String> {
    let Some(checkout) = Checkout::find(dir)? else {
        return Ok(None);
    };
    let directory = fs::metadata(&checkout.git_dir).map_err(|e| e.to_string())?;
    Ok(Some(CheckoutIdentity {
        checkout,
        directory: (directory.dev(), directory.ino()),
    }))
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

/// Whether this checkout is on a commit, so that a branch can start there.
/// Reads one or two small files, because the window waits for the answer. When
/// it can't tell it says yes, and Git has the last word.
pub fn has_commit(checkout: &Path) -> bool {
    let git = checkout.join(".git");
    let Ok(Some(head)) = read_small(&git.join("HEAD"), 16 * 1024) else {
        return true;
    };
    let Ok(head) = std::str::from_utf8(&head) else {
        return true;
    };
    let Some(name) = head.trim_end().strip_prefix("ref: ") else {
        return true;
    };
    if git.join(name).exists() || git.join("reftable").exists() {
        return true;
    }
    let packed = git.join("packed-refs");
    match read_small(&packed, 1024 * 1024) {
        Ok(Some(refs)) => std::str::from_utf8(&refs).map_or(true, |refs| {
            refs.lines()
                .any(|line| line.split_once(' ').is_some_and(|(_, other)| other == name))
        }),
        Ok(None) => {
            !matches!(packed.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        }
        Err(_) => true,
    }
}

impl Checkout {
    fn find(dir: &Path) -> Result<Option<Self>, String> {
        let dir = canonical(dir)?;
        let Some(marker) = checkout_root(&dir) else {
            return Ok(None);
        };
        if super::guard::left().is_some() {
            super::guard::check_head(marker)?;
        }
        let output = run(
            &dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--absolute-git-dir",
                "--git-common-dir",
                "HEAD",
                "--symbolic-full-name",
                "HEAD",
            ]
            .map(OsStr::new),
        )?;
        let said = std::str::from_utf8(&output.stdout).map_err(|_| "Invalid Git checkout path.")?;
        let said: Vec<_> = said.split_terminator('\n').collect();
        // Before the first commit, Git answers what it can and then fails.
        let (root, git_dir, common, head, branch) = match (output.status.success(), &said[..]) {
            (true, &[root, git_dir, common, head, name]) => (
                root,
                git_dir,
                common,
                Some(head.to_owned()),
                name.strip_prefix("refs/heads/").map(str::to_owned),
            ),
            (false, &[root, git_dir, common, ..]) => (root, git_dir, common, None, branch(&dir)?),
            (true, _) => return Err("Invalid Git checkout paths.".into()),
            (false, _) => return Err(error(&output)),
        };
        let root = Path::new(root);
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
            head,
            branch,
        }))
    }

    pub fn open(dir: &Path) -> Result<Self, String> {
        Self::find(dir)?.ok_or_else(|| "The Git checkout is missing.".into())
    }

    fn linked_at(&self, root: &Path, common: &Path) -> Result<bool, String> {
        if self.root != root
            || canonical(&self.common)? != common
            || canonical(&self.git_dir)?.parent() != Some(common.join("worktrees").as_path())
        {
            return Ok(false);
        }
        // A copied gitfile would otherwise share the original's index and branch.
        let link = read_small(&self.git_dir.join("gitdir"), 64 * 1024)?;
        let Some(link) = link.and_then(|bytes| String::from_utf8(bytes).ok()) else {
            return Ok(false);
        };
        let marker = self.git_dir.join(link.trim_end_matches('\n'));
        Ok(canonical(&marker).ok() == Some(root.join(".git")))
    }

    pub fn head(&self) -> Result<String, String> {
        self.head.clone().ok_or_else(|| NO_COMMIT.into())
    }
}

const NO_COMMIT: &str = "This project has no commits yet. Make the first one, then try again.";

fn canonical(dir: &Path) -> Result<PathBuf, String> {
    dir.canonicalize().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            format!(
                "{} is missing. Move it back, then try again.",
                dir.display()
            )
        }
        _ => format!("Globe can’t open {}. {e}", dir.display()),
    })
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

/// Git status hides edits behind assume-unchanged and skip-worktree.
fn full_index_visible(root: &Path) -> Result<bool, String> {
    let flags = git(root, &["ls-files", "-v", "-z"].map(OsStr::new))?;
    Ok(flags
        .split(|b| *b == 0)
        .all(|path| path.is_empty() || path.starts_with(b"H ")))
}

pub fn discover(project: &Path) -> Result<Option<Repository>, String> {
    let Some(checkout) = Checkout::find(project)? else {
        return Ok(None);
    };
    Ok(Some(Repository {
        head: checkout.head()?,
        root: checkout.root,
        branch: checkout.branch,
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

/// The commit both comparison threads start at, even when the branch moves.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Pin {
    pub branch: String,
    pub commit: String,
    project: PathBuf,
    repository: (u64, u64),
}

fn repository_id(common: &Path) -> Result<(u64, u64), String> {
    let dir = fs::metadata(common).map_err(|error| error.to_string())?;
    Ok((dir.dev(), dir.ino()))
}

/// Reads the project and the branch and commit to show before the two sends.
pub fn comparison_pin(project: &Path) -> Result<Pin, String> {
    let checkout = Checkout::open(project)?;
    Ok(Pin {
        commit: checkout.head()?,
        branch: checkout
            .branch
            .ok_or("Switch to a local branch to compare models.")?,
        project: checkout.root.join(checkout.subdir),
        repository: repository_id(&checkout.common)?,
    })
}

impl Pin {
    fn verify(&self, project: &Path, checkout: &Checkout) -> Result<(), String> {
        let commit = commit_id(&self.commit)?;
        if self.project != checkout.root.join(&checkout.subdir)
            || self.repository != repository_id(&checkout.common)?
        {
            return Err(
                "The project changed since you chose the comparison. Nothing was sent.".into(),
            );
        }
        if tip(project, &self.branch)?.is_none() {
            return Err("The comparison’s base branch is gone. Nothing was sent.".into());
        }
        if commit.len() != checkout.head()?.len()
            || text(project, &["cat-file", "-t", commit].map(OsStr::new)).as_deref() != Ok("commit")
        {
            return Err("The comparison’s commit is no longer available. Nothing was sent.".into());
        }
        Ok(())
    }

    fn verify_target(&self, target: &Target) -> Result<(), String> {
        let checkout = Checkout::open(&target.project)?;
        self.verify(&target.project, &checkout)?;
        if target.tree.sparse.is_some()
            || !target.tree.companions.is_empty()
            || target.tree.start != self.commit
            || target.tree.base.as_ref() != Some(&self.branch)
            || target.tree.branch == self.branch
            || target.tree.subdir != checkout.subdir
        {
            return Err("This copy no longer matches the comparison you reviewed.".into());
        }
        Ok(())
    }

    /// Unlike a later prompt, the first must still see the exact, clean copy.
    pub fn check(&self, workspace: &Workspace) -> Result<Checked, Unusable> {
        let Workspace::Worktree(target) = workspace else {
            return Err(Unusable::Other(
                "A comparison needs a separate copy.".into(),
            ));
        };
        self.verify_target(target)?;
        let place = validate(target).map_err(|why| match why {
            Unusable::Gone(_) => Unusable::Gone(format!(
                "The comparison’s copy is missing. If you moved it, put it back at {}. Otherwise recreate it at {}.",
                target.root.display(), self.commit
            )),
            other => other,
        })?;
        if place.head.as_ref() != Some(&self.commit)
            || place.branch.as_ref() != Some(&target.tree.branch)
            || place.cwd != place.root.join(&target.tree.subdir)
            || dirty(&place.root)?
            || !full_index_visible(&place.root)?
        {
            return Err(Unusable::Other(
                "This copy changed before the comparison started. Restore it to the selected commit and try again.".into(),
            ));
        }
        Ok(place.checked())
    }
}

/// A normal thread follows the branch tip. A comparison starts at the commit shown.
pub enum Start<'a> {
    Branch(Option<&'a str>),
    Pinned(&'a Pin),
}

impl<'a> From<Option<&'a str>> for Start<'a> {
    fn from(branch: Option<&'a str>) -> Self {
        Self::Branch(branch)
    }
}

/// Git reads the other worktrees while adding one. Two simultaneous adds can
/// read a half-written `commondir`. All checkouts share this directory, even
/// when the two projects were opened from different linked worktrees.
fn lock_worktrees(project: &Path, stop: &Stop) -> Result<fs::File, String> {
    let (_, common, _) = repository_of(project)?;
    let lock = fs::File::open(&common).map_err(|e| e.to_string())?;
    let started = Instant::now();
    loop {
        if stop.stopped() {
            return Err("Stopped.".into());
        }
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(fs::TryLockError::Error(e)) => return Err(e.to_string()),
            Err(fs::TryLockError::WouldBlock) if started.elapsed() >= LONG => {
                return Err("Timed out waiting for another checkout. Try again.".into());
            }
            Err(fs::TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

const HANDOFF_CHANGED: &str =
    "The managed checkout no longer matches the pending worktree handoff.";

pub struct PendingHandoff {
    pub target: Target,
    pub fresh: bool,
    folder: (u64, u64),
    marker: PathBuf,
    intent: Vec<u8>,
}

impl PendingHandoff {
    // Write the claim before exposing the empty directory at the thread path.
    // A crash before the no-replace rename cannot block another attempt.
    fn publish(&self, stage: tempfile::TempDir) -> std::io::Result<()> {
        use rustix::fs::{RenameFlags, renameat_with};
        let root = &self.target.root;
        let parent = root.parent().ok_or(std::io::ErrorKind::InvalidInput)?;
        let directory = crate::workspace_files::open_physical_root(parent)?;
        let mut marker = tempfile::NamedTempFile::new_in(parent)?;
        marker.write_all(&self.intent)?;
        marker.as_file().sync_all()?;
        marker.persist_noclobber(&self.marker)?;
        directory.sync_all()?;
        renameat_with(
            &directory,
            stage
                .path()
                .file_name()
                .ok_or(std::io::ErrorKind::InvalidInput)?,
            &directory,
            root.file_name().ok_or(std::io::ErrorKind::InvalidInput)?,
            RenameFlags::NOREPLACE,
        )?;
        let _ = stage.keep();
        directory.sync_all()
    }

    fn owned_parent(&self) -> Result<fs::File, String> {
        use crate::workspace_files::{open_file, open_physical_root};
        let parent = open_physical_root(self.marker.parent().ok_or(HANDOFF_CHANGED)?)
            .map_err(|_| HANDOFF_CHANGED)?;
        let file = open_file(&parent, self.marker.file_name().ok_or(HANDOFF_CHANGED)?)
            .map_err(|_| HANDOFF_CHANGED)?;
        let info = file.metadata().map_err(|_| HANDOFF_CHANGED)?;
        let mut bytes = Vec::new();
        if info.mode() & 0o077 != 0
            || info.uid() != rustix::process::geteuid().as_raw()
            || info.nlink() != 1
            || file
                .take(self.intent.len() as u64 + 1)
                .read_to_end(&mut bytes)
                .is_err()
            || bytes != self.intent
            || RepositoryScope::identity(&self.target.root)? != self.folder
        {
            return Err(HANDOFF_CHANGED.into());
        }
        Ok(parent)
    }

    pub fn verify_handoff_target(&self) -> Result<(), String> {
        self.owned_parent()?;
        let target = &self.target;
        let checked = super::Workspace::from(target)
            .check()
            .map_err(String::from)?;
        if !checked.matches_handoff(&target.root, &target.tree) {
            return Err(HANDOFF_CHANGED.into());
        }
        Ok(())
    }

    pub fn verify_handoff(&self) -> Result<(), String> {
        self.verify_handoff_target()?;
        let target = &self.target;
        if let Some(selection) = &target.tree.sparse {
            selection.verify_index(&target.root)?;
        }
        let args = [
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=normal",
            "--ignored=matching",
            "--ignore-submodules=none",
        ]
        .map(OsStr::new);
        let status = super::repositories::inspect(&target.root, &args)?;
        if !super::command::succeeded(status, &args)?.is_empty() {
            return Err(
                "The pending checkout contains changes. Review them before retrying.".into(),
            );
        }
        Ok(())
    }

    fn recover(&self) -> Result<(), String> {
        self.verify_handoff()?;
        let root = &self.target.root;
        refuse_unfinished(root)?;
        if self.target.tree.sparse.is_some() {
            return Ok(());
        }
        if !full_index_visible(root)? {
            return Err(HANDOFF_CHANGED.into());
        }
        Ok(())
    }

    pub fn finish_handoff(&self) {
        if let Ok(parent) = self.owned_parent()
            && let Some(name) = self.marker.file_name()
        {
            let _ = rustix::fs::unlinkat(&parent, name, rustix::fs::AtFlags::empty());
        }
    }
}

impl CheckoutIdentity {
    pub fn local_handoff_commit(
        &self,
        branch: &str,
        requested: Option<&str>,
    ) -> Result<String, String> {
        let base = self.handoff_base(branch, requested)?;
        tip(&self.checkout.root, base)?
            .ok_or_else(|| "Select an existing local base branch.".into())
    }

    fn handoff_base<'a>(
        &'a self,
        branch: &str,
        requested: Option<&'a str>,
    ) -> Result<&'a str, String> {
        let base = requested
            .filter(|name| *name != "HEAD")
            .or(self.checkout.branch.as_deref())
            .ok_or("The project has a detached HEAD. Supply a base branch.")?;
        for name in [base, branch] {
            if name.is_empty()
                || name.len() > 1024
                || name.starts_with('-')
                || name == "HEAD"
                || name.chars().any(char::is_control)
                || text(
                    &self.checkout.root,
                    &["check-ref-format", "--branch", name].map(OsStr::new),
                )
                .as_deref()
                    != Ok(name)
            {
                return Err("Enter a valid branch name.".into());
            }
        }
        Ok(base)
    }

    /// A retry may finish only the checkout reserved for this thread and request.
    pub fn create_handoff(
        &self,
        project: &Path,
        root: &Path,
        branch: &str,
        requested_base: Option<&str>,
        remote: Option<&RemoteHandoff>,
        sparse: Option<(&SparseCheckout, &str)>,
    ) -> Result<PendingHandoff, String> {
        let _exclusive = lock_now(project)?;
        let source = &self.checkout;
        if source.root != project
            || source.git_dir != project.join(".git")
            || source.common != source.git_dir
            || !source.git_dir.symlink_metadata().is_ok_and(|m| m.is_dir())
            || !root.is_absolute()
            || root.starts_with(project)
            || checkout_identity(project)?.as_ref() != Some(self)
        {
            return Err(
                "Choose a local repository root with an unused managed worktree path.".into(),
            );
        }
        let current = source.head()?;
        let base = self.handoff_base(branch, requested_base)?;
        let names = text(
            project,
            &[
                "for-each-ref",
                "--format=%(refname:lstrip=2)",
                "refs/heads/",
            ]
            .map(OsStr::new),
        )?;
        let local = names.lines().any(|name| name == base);
        if !local && remote.is_none() {
            return Err("Select an existing local base branch.".into());
        }
        let start = match remote {
            Some(review) => review.commit.clone(),
            None => tip(project, base)?.ok_or("Select an existing local base branch.")?,
        };
        if let Some((selection, reviewed)) = sparse {
            if start != reviewed {
                return Err(HANDOFF_CHANGED.into());
            }
            selection.check_tree(project, &start)?;
        }
        let recheck = || -> Result<(), String> {
            if sparse.is_some() {
                SparseCheckout::check_project(project)?;
            }
            if checkout_identity(project)?.as_ref() != Some(self) {
                return Err(HANDOFF_CHANGED.into());
            }
            if let Some(review) = remote {
                if review.source.base != base || review.source.local_tip.is_some() != local {
                    return Err(HANDOFF_CHANGED.into());
                }
                review.source.recheck(project)?;
            } else if (source.branch.as_deref() == Some(base) && current != start)
                || tip(project, base)?.as_ref() != Some(&start)
            {
                return Err("The project or local base branch changed before checkout.".into());
            }
            Ok(())
        };
        let pending = |path: &Path| -> Result<PendingHandoff, String> {
            let folder = RepositoryScope::identity(path)?;
            let created = path.symlink_metadata().and_then(|info| info.created()).ok();
            let tree = Worktree {
                branch: branch.to_owned(),
                // Merge targets must be local branches, never a tracking ref.
                base: local.then(|| base.to_owned()),
                start: start.clone(),
                subdir: PathBuf::new(),
                sparse: sparse.map(|(selection, _)| selection.clone()),
                companions: Vec::new(),
                from_remote: remote.is_some(),
            };
            // Keep the original local-only marker readable across upgrades.
            let request = match remote {
                Some(review) => serde_json::json!([requested_base, review.marker()]),
                None => serde_json::json!(requested_base),
            };
            let intent = serde_json::to_vec(&(
                project,
                RepositoryScope::identity(project)?,
                self.directory,
                &source.branch,
                &current,
                root,
                folder,
                created,
                request,
                &tree,
            ))
            .map_err(|e| e.to_string())?;
            Ok(PendingHandoff {
                // Only a newly staged folder can request setup. Even an empty
                // directory recovered from a previous claim is a retry.
                fresh: path != root,
                target: Target {
                    project: project.to_owned(),
                    root: root.to_owned(),
                    tree,
                },
                folder,
                marker: root.with_extension(format!("handoff-{}-{}", folder.0, folder.1)),
                intent,
            })
        };
        if let Some(entry) = registration(project, root)? {
            if field(&entry, BRANCH) != Some(branch)
                || field(&entry, "HEAD ") != Some(start.as_str())
                || entry
                    .lines()
                    .any(|line| line.starts_with("locked") || line.starts_with("prunable"))
            {
                return Err(HANDOFF_CHANGED.into());
            }
            let claim = pending(root)?;
            claim.recover()?;
            recheck()?;
            return Ok(claim);
        }
        if names.lines().any(|name| {
            name.eq_ignore_ascii_case(branch)
                || name
                    .strip_prefix(branch)
                    .is_some_and(|suffix| suffix.starts_with('/'))
                || branch
                    .strip_prefix(name)
                    .is_some_and(|suffix| suffix.starts_with('/'))
        }) || tip(project, branch)?.is_some()
            || beside_globe(project, branch)? != branch
        {
            return Err("That branch already exists or conflicts with another branch.".into());
        }
        let mut args = vec![
            "worktree".as_ref(),
            "add".as_ref(),
            "--quiet".as_ref(),
            "--no-track".as_ref(),
            "-b".as_ref(),
            branch.as_ref(),
            "--".as_ref(),
            root.as_os_str(),
            start.as_ref(),
        ];
        if sparse.is_some() {
            args.insert(2, OsStr::new("--no-checkout"));
        }
        let mut cmd = super::command::saved(project, &args, None);
        super::repositories::without_filters(project, &mut cmd)?;
        recheck()?;
        let claim = match root.symlink_metadata() {
            Ok(info) if info.is_dir() => pending(root)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let parent = root.parent().ok_or(HANDOFF_CHANGED)?;
                let stage = tempfile::tempdir_in(parent).map_err(|e| e.to_string())?;
                let claim = pending(stage.path())?;
                claim.publish(stage).map_err(|e| e.to_string())?;
                claim
            }
            _ => return Err(HANDOFF_CHANGED.into()),
        };
        claim.owned_parent()?;
        if canonical(root)? != root
            || !root
                .read_dir()
                .is_ok_and(|mut entries| entries.next().is_none())
        {
            return Err("The managed worktree folder changed during checkout.".into());
        }
        let output = super::command::bounded(&mut cmd, "Git", std::time::Duration::from_secs(45))?;
        super::command::succeeded(output, &args)?;
        if let Some((selection, _)) = sparse {
            claim.owned_parent()?;
            recheck()?;
            selection.populate(&claim.target)?;
        }
        claim.verify_handoff()?;
        if let Some(review) = remote {
            review.source.recheck(project)?;
        }
        Ok(claim)
    }
}

impl Worktree {
    pub(super) fn require_full_checkout(&self) -> Result<(), String> {
        if self.sparse.is_some() {
            return Err("Globe cannot merge, fork or recreate a sparse worktree. Review the complete branch in Git.".into());
        }
        Ok(())
    }
}

/// Makes the folder of a thread, on a new branch.
pub fn create<'a>(
    project: &Path,
    root: &Path,
    branch_name: &str,
    base: impl Into<Start<'a>>,
    stop: &Stop,
) -> Result<Worktree, String> {
    let _registration = lock_worktrees(project, stop)?;
    let checkout = Checkout::open(project)?;
    let (base, start) = match base.into() {
        Start::Branch(Some(name)) => {
            let start = tip(project, name)?.ok_or("Select an existing local base branch.")?;
            (Some(name.to_owned()), start)
        }
        Start::Branch(None) => (checkout.branch.clone(), checkout.head()?),
        Start::Pinned(pin) => {
            pin.verify(project, &checkout)?;
            (Some(pin.branch.clone()), pin.commit.clone())
        }
    };
    let tree = Worktree {
        branch: branch_name.to_owned(),
        base,
        subdir: checkout.subdir.clone(),
        sparse: None,
        companions: Vec::new(),
        from_remote: false,
        start: start.clone(),
    };
    make(project, &checkout, root, tree, &start, stop, None)
}

/// [`create`] for a thread that goes on from where another one was, at `head`. It
/// has the same base, so what the other one had committed by then is its work too.
/// The files are those of the tree in `files`, or else of that commit.
pub(super) fn create_at(
    old: &Target,
    root: &Path,
    branch: &str,
    head: &str,
    stop: &Stop,
    files: Option<(&str, &Store)>,
) -> Result<Worktree, String> {
    old.tree.require_full_checkout()?;
    let _registration = lock_worktrees(&old.project, stop)?;
    let tree = Worktree {
        branch: branch.to_owned(),
        companions: Vec::new(),
        ..old.tree.clone()
    };
    let checkout = Checkout::open(&old.project)?;
    make(&old.project, &checkout, root, tree, head, stop, files)
}

/// Makes the folder and the branch of `tree`, at the commit `head`. If this fails,
/// neither is left.
fn make(
    project: &Path,
    checkout: &Checkout,
    root: &Path,
    tree: Worktree,
    head: &str,
    stop: &Stop,
    files: Option<(&str, &Store)>,
) -> Result<Worktree, String> {
    let branch_name = tree.branch.as_str();
    if !root.is_absolute() || root.is_symlink() {
        return Err("Expected an absolute worktree path without a symlink.".into());
    }
    // --branch can expand @{-1} to a different name.
    if text(
        project,
        &["check-ref-format", "--branch", branch_name].map(OsStr::new),
    )
    .as_deref()
        != Ok(branch_name)
    {
        return Err("Git doesn’t allow this branch name. Leave out spaces, two dots in a row and signs such as ~ ^ : ? and *.".into());
    }
    if !tree.subdir.as_os_str().is_empty() {
        let mut object = std::ffi::OsString::from(format!("{head}:"));
        object.push(&tree.subdir);
        if text(project, &["cat-file".as_ref(), "-t".as_ref(), &object]).as_deref() != Ok("tree") {
            return Err("The project folder is missing from the selected commit.".into());
        }
    }
    // worktree add -b can leave a branch behind if the directory is occupied.
    if root.try_exists().map_err(|e| e.to_string())?
        && !root
            .read_dir()
            .is_ok_and(|mut entries| entries.next().is_none())
        && !clear_unused(project, root, head)?
    {
        return Err(format!(
            "Something is already in {}, where this thread’s copy goes. Move it away, then try again.",
            root.display()
        ));
    }
    let parent = root.parent().ok_or("Missing worktree parent folder.")?;
    fs::create_dir_all(parent).map_err(|e| format!("Cannot create {}. {e}", parent.display()))?;
    let branch_name = beside_globe(project, branch_name)?;
    let options: &[_] = match files {
        Some(_) => &["--no-checkout"],
        None => &[],
    };
    add(project, root, Some(&branch_name), options, head, stop).map_err(|why| {
        if why.contains("cannot lock ref") && why.contains("' exists") {
            format!("The name {branch_name} clashes with a branch you have. Choose another name.")
        } else if why.contains("Permission denied") || why.contains("Read-only file system") {
            // Git names what it couldn't write. The copies are in Globe's own folder.
            let copies = why.contains(&*parent.to_string_lossy());
            let (what, folder) = match copies {
                true => ("make a copy in", parent),
                false => ("add a branch to", checkout.common.as_path()),
            };
            format!(
                "Globe can’t {what} {}. Allow changes to that folder, then try again.",
                folder.display()
            )
        } else {
            why
        }
    })?;
    let target = Target {
        project: project.to_owned(),
        root: root.to_owned(),
        tree: Worktree {
            branch: branch_name,
            ..tree
        },
    };
    let filled = match files {
        Some((files, store)) => fill(&target, files, store, stop),
        None => Ok(()),
    };
    let made = filled.and_then(|()| validate(&target).map_err(|why| why.to_string()));
    made.inspect_err(|_| remove_new(project, root, &target.tree.branch, head))?;
    Ok(target.tree)
}

/// Puts the files of a tree into an empty worktree. None of them is staged.
pub(super) fn fill(target: &Target, files: &str, store: &Store, stop: &Stop) -> Result<(), String> {
    let root = &target.root;
    // Until the commit takes its place, the index names what only the store has. An
    // index like that in the repository would keep `git gc` from working there if
    // Globe ended now. So it is beside the store until it is done.
    let store = store.with_new_index(root.file_name().unwrap_or_default());
    let read = [
        "read-tree",
        "--reset",
        "-u",
        "--no-sparse-checkout",
        "--no-recurse-submodules",
        files,
    ];
    git_with(root, &read.map(OsStr::new), Some(&store), stop, LONG)?;
    let reset = ["reset", "--mixed", "--quiet"].map(OsStr::new);
    git_with(root, &reset, Some(&store), stop, LONG)?;
    let index = ["rev-parse", "--git-path", "index"].map(OsStr::new);
    store.move_index(&root.join(text(root, &index)?))
}

/// Removes a folder that was made for a new thread, with its branch, because nothing
/// came of it. A branch that has moved on since stays.
pub(super) fn remove_new(project: &Path, root: &Path, branch: &str, head: &str) {
    // It can have got another name, to stay out of the way of one that was there.
    let entry = registration(project, root).ok().flatten();
    let entry = entry.as_deref().and_then(|entry| field(entry, BRANCH));
    let branch = entry.unwrap_or(branch).to_owned();
    unregister(project, root);
    delete_branch(project, &branch, head);
}

/// A folder that is there again.
#[derive(Debug)]
pub struct Again {
    pub tree: Worktree,
    /// Why the files that weren't committed aren't, although they were kept.
    pub without: Option<String>,
    /// Only a new checkout requested by its desktop owner can run project setup.
    pub setup: Option<Result<(), String>>,
}

/// A missing copy can resume with saved files, or start a pending comparison.
#[derive(Clone, Copy)]
pub enum Restore<'a> {
    Kept(&'a Kept, &'a Path),
    Pinned(&'a Pin),
    /// Until its first turn, a handoff is bound to this exact folder and
    /// the reviewed start, even if a local merge target has moved on.
    Handoff(&'a Path),
}

/// Makes the folder of a thread again after somebody deleted it, on the branch
/// it had last. What was never committed is lost, and so says [`Unusable::Gone`].
///
/// Without that branch, it starts from the base as it is now. People delete a
/// branch once it is merged, and the commit the thread began at lacks its work.
/// A handoff reviewed from a remote commit stays on its starting commit.
///
/// Restore kept files when the branch hasn't moved since. A comparison that hasn't
/// started yet always uses its pinned commit, including when its branch was deleted.
pub fn recreate(
    target: &Target,
    restore: Option<Restore<'_>>,
    stop: &Stop,
) -> Result<Again, String> {
    target.tree.require_full_checkout()?;
    if !target.tree.companions.is_empty() {
        return Err("A single worktree cannot recreate the attached repositories.".into());
    }
    let Target {
        project,
        root,
        tree,
    } = target;
    let _registration = lock_worktrees(project, stop)?;
    let half_made = || {
        let entry = registration(project, root).ok().flatten();
        entry.is_some_and(|entry| field(&entry, "locked ") == Some(HALF_MADE))
    };
    if root.symlink_metadata().is_ok() && !half_made() {
        return Err("This thread’s folder is back. Send your message again.".into());
    }
    let start = commit_id(&tree.start)?;
    let branch = last_branch(target);
    let tip = tip(project, &branch)?;
    let kept = match restore {
        Some(Restore::Handoff(expected)) => {
            if root != expected
                || branch != tree.branch
                || tip.as_ref().is_some_and(|head| head != &tree.start)
            {
                return Err(HANDOFF_CHANGED.into());
            }
            None
        }
        Some(Restore::Pinned(pin)) => {
            pin.verify_target(target)?;
            if branch != tree.branch || tip.as_ref().is_some_and(|head| *head != pin.commit) {
                return Err(
                    "The comparison’s private branch changed. Restore it before trying again."
                        .into(),
                );
            }
            None
        }
        Some(Restore::Kept(kept, stores)) => Some((kept, stores)),
        None => None,
    };
    let parent = root.parent().ok_or("Missing worktree parent folder.")?;
    fs::create_dir_all(parent).map_err(|e| format!("Cannot create {}. {e}", parent.display()))?;
    // They take the place of a checkout. On top of one, a file that the thread had
    // deleted would be there again.
    let files = match kept.map(|(kept, stores)| {
        let files = kept
            .single_repository()
            .and_then(|()| kept.primary.open(stores, project, stop));
        (files, &kept.primary)
    }) {
        Some((Ok(Some(_)), kept)) if tip.as_ref() != Some(&kept.head) => Err(match tip {
            Some(_) => "The branch has moved on since Globe kept them.".into(),
            None => "The thread’s branch is gone.".into(),
        }),
        Some((files, _)) => files,
        None => Ok(None),
    };
    // Git still lists the deleted folder, and refuses to add it twice.
    unregister(project, root);
    let (made, start) = if tip.is_some() {
        let empty: &[_] = match files {
            // Without a file, it would look as if the thread had deleted all of them. If
            // Globe ends now, the lock says that nobody has worked there.
            Ok(Some(_)) => &["--no-checkout", "--lock"],
            _ => &[],
        };
        (
            add(project, root, None, empty, &branch, stop),
            start.to_owned(),
        )
    } else {
        let start = match restore {
            Some(Restore::Pinned(pin)) => pin.commit.clone(),
            Some(Restore::Handoff(_)) => start.to_owned(),
            _ => base_now(project, tree)?.unwrap_or(start.to_owned()),
        };
        let made = add(project, root, Some(&branch), &[], &start, stop);
        (made, start)
    };
    made.map_err(|why| {
        let elsewhere = ["already used by worktree at ", "already checked out at "]
            .iter()
            .find_map(|said| why.split_once(said));
        match elsewhere {
            Some((_, path)) => format!(
                "{branch} is open in another folder, {}. Switch that folder to a different branch, then try again.",
                path.trim_matches('\'')
            ),
            None => why,
        }
    })?;
    let without = match files {
        Ok(None) => None,
        Err(why) => Some(why),
        Ok(Some((files, store))) => match fill(target, files, &store, stop) {
            Ok(()) => None,
            // Half of it would look like the thread's work.
            Err(why) if stop.stopped() || !as_committed(root) => {
                unregister(project, root);
                return Err(why);
            }
            Err(why) => Some(why),
        },
    };
    let unlock = ["worktree", "unlock", "--"].map(OsStr::new);
    if half_made() {
        git(project, &[&unlock[..], &[root.as_os_str()]].concat())?;
    }
    validate(target)?;
    let tree = Worktree {
        branch,
        start,
        ..tree.clone()
    };
    Ok(Again {
        tree,
        without,
        setup: None,
    })
}

/// What Git writes down about a folder that `git worktree add --lock` made.
const HALF_MADE: &str = "added with --lock";

/// Makes a folder that nobody has worked in what its commit says, whatever is there.
/// Nothing stops it halfway.
fn as_committed(root: &Path) -> bool {
    let run = |args: &[&str]| {
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        git_long(root, &args, &Stop::default()).is_ok()
    };
    run(&["reset", "--hard", "--quiet"]) && run(&["clean", "-ffdxq"])
}

/// The newest commit of a local base, if it has all that the thread began with.
fn base_now(project: &Path, tree: &Worktree) -> Result<Option<String>, String> {
    if tree.from_remote {
        return Ok(None);
    }
    let Some(base) = &tree.base else {
        return Ok(None);
    };
    let Some(newest) = tip(project, base)? else {
        return Ok(None);
    };
    Ok(ancestor(project, &tree.start, &newest)?.then_some(newest))
}

/// The branch that Git last saw in the folder of a thread. The agent or the user
/// may have renamed it since Globe looked.
fn last_branch(target: &Target) -> String {
    let entry = registration(&target.project, &target.root).ok().flatten();
    let branch = entry.as_deref().and_then(|entry| field(entry, BRANCH));
    branch.unwrap_or(&target.tree.branch).to_owned()
}

/// `git worktree add`, on a `new` branch if it has a name, and otherwise on the one
/// in `from`. It leaves nothing behind when it fails. The caller has checked that
/// nothing is at `root`.
fn add(
    project: &Path,
    root: &Path,
    new: Option<&str>,
    options: &[&str],
    from: &str,
    stop: &Stop,
) -> Result<(), String> {
    let new = match new {
        Some(name) => Some((name, tip(project, name)?.is_some())),
        None => None,
    };
    // Its progress would be taken for the reason of a failure.
    let mut args = ["worktree", "add", "--quiet"].map(OsStr::new).to_vec();
    if let Some((name, _)) = new {
        args.extend(["--no-track", "-b", name].map(OsStr::new));
    }
    args.extend(options.iter().map(OsStr::new));
    args.extend(["--".as_ref(), root.as_os_str(), from.as_ref()]);
    let mut tries = TRIES;
    loop {
        let Err(why) = git_long(project, &args, stop) else {
            return Ok(());
        };
        // Git cleans up by itself, unless it was killed.
        unregister(project, root);
        // It makes the branch before the folder, and one left behind would fail every
        // later try. This removes it only as Git made it.
        if let Some((name, false)) = new {
            delete_branch(project, name, from);
        }
        if stop.stopped() || !met_half_made(&why, &mut tries) {
            return Err(why);
        }
    }
}

/// Makes Git forget a worktree and deletes what is left of its folder. Only for
/// a folder that holds nothing anybody made.
fn unregister(project: &Path, root: &Path) {
    // Twice, because Git locks a worktree while it fills it.
    let args = ["worktree", "remove", "--force", "--force", "--"].map(OsStr::new);
    let _ = git(project, &[&args[..], &[root.as_os_str()]].concat());
}

/// Clears a folder that [`add`] began or finished while Globe quit or crashed,
/// before any thread knew of it. Returns false for anything else.
fn clear_unused(project: &Path, root: &Path, start: &str) -> Result<bool, String> {
    let root = canonical(root)?;
    let Some(entry) = registration(project, &root)? else {
        return Ok(false);
    };
    let unfinished = field(&entry, "locked ") == Some("initializing");
    let head = field(&entry, "HEAD ").unwrap_or_default();
    let nothing_new = ancestor(project, head, start).unwrap_or(false);
    if !nothing_new || !(unfinished || !dirty(&root)?) {
        return Ok(false);
    }
    unregister(project, &root);
    if let Some(name) = field(&entry, BRANCH) {
        delete_branch(project, name, head);
    }
    Ok(!root.exists())
}

const BRANCH: &str = "branch refs/heads/";

/// What Git lists about the worktree at `root`, whether or not the folder is
/// still there.
fn registration(project: &Path, root: &Path) -> Result<Option<String>, String> {
    // Git wrote down the real path, and the folder may have gone with its parents.
    let real = |path: &Path| {
        path.ancestors().find_map(|up| {
            let rest = path.strip_prefix(up).ok()?;
            Some(up.canonicalize().ok()?.join(rest))
        })
    };
    let root = real(root);
    let list = text(
        project,
        &["worktree", "list", "--porcelain"].map(OsStr::new),
    )?;
    let mut entries = list.split("\n\n");
    let found = entries.find(|entry| {
        let path = field(entry, "worktree ");
        root.is_some() && path.and_then(|path| real(Path::new(path))) == root
    });
    Ok(found.map(str::to_owned))
}

fn field<'a>(entry: &'a str, name: &str) -> Option<&'a str> {
    entry.lines().find_map(|line| line.strip_prefix(name))
}

/// Deletes a branch if it is still at this commit.
fn delete_branch(project: &Path, name: &str, commit: &str) {
    let reference = format!("refs/heads/{name}");
    let _ = git(
        project,
        &["update-ref", "-d", &reference, commit].map(OsStr::new),
    );
}

/// Git can't have both `globe` and `globe/task`, so a project with a branch
/// called `globe` gets `globe-task`.
fn beside_globe(project: &Path, name: &str) -> Result<String, String> {
    let Some(rest) = name.strip_prefix("globe/") else {
        return Ok(name.to_owned());
    };
    // On a disk that ignores case, `Globe` is in the way too.
    let found = text(
        project,
        &[
            "for-each-ref",
            "--ignore-case",
            "--format=%(refname:lstrip=2)",
            "refs/heads/globe",
        ]
        .map(OsStr::new),
    )?;
    let clash = found.lines().any(|name| name.eq_ignore_ascii_case("globe"));
    Ok(if clash {
        format!("globe-{rest}")
    } else {
        name.to_owned()
    })
}

/// The commit a local branch is at, if there is such a branch.
pub(super) fn tip(dir: &Path, name: &str) -> Result<Option<String>, String> {
    let reference = format!("refs/heads/{name}");
    let output = run(
        dir,
        &["show-ref", "--verify", "--hash", "--", &reference].map(OsStr::new),
    )?;
    if !output.status.success() {
        return Ok(None);
    }
    let hash = String::from_utf8(output.stdout).map_err(|_| "Invalid Git commit.")?;
    Ok(Some(hash.trim_end().to_owned()))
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
    let start = checkout.head()?;
    let branch = checkout.branch.ok_or("Detached worktree")?;
    if expected.is_some_and(|name| name != branch) {
        return Err("Imported branch has changed.".into());
    }
    let target = Target {
        project: project.to_owned(),
        root: checkout.root,
        tree: Worktree {
            branch,
            base: None,
            start,
            subdir: Checkout::open(project)?.subdir,
            sparse: None,
            companions: Vec::new(),
            from_remote: false,
        },
    };
    let project = Checkout::open(project)?;
    if project.branch.as_ref() == Some(&target.tree.branch) {
        return Err("The project has this branch open itself.".into());
    }
    let verified = validate(&target)?.cwd;
    if verified != cwd && target.root != cwd {
        return Err("Imported folder does not match the project.".into());
    }
    Ok(target)
}

/// A thread's folder that passed [`validate`].
pub(super) struct Place {
    pub root: PathBuf,
    /// Where the thread works: the project's own folder within `root`.
    pub cwd: PathBuf,
    /// Nothing in the middle of a rebase.
    pub branch: Option<String>,
    pub(super) head: Option<String>,
}

impl Place {
    pub(super) fn checked(self) -> Checked {
        Checked {
            folder: self.cwd,
            branch: self.branch,
            head: self.head,
        }
    }

    pub fn head(&self) -> Result<String, String> {
        self.head
            .clone()
            .ok_or_else(|| "This branch has no commits yet. Make one, then try again.".into())
    }

    pub fn on_branch(&self) -> Result<&str, String> {
        self.branch.as_deref().ok_or_else(|| {
            "This thread isn’t on a branch right now. Ask the agent to finish its rebase or to switch to a branch.".into()
        })
    }
}

/// The commit a thread started at comes from a file, and goes into Git commands.
fn commit_id(start: &str) -> Result<&str, String> {
    if matches!(start.len(), 40 | 64) && start.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(start)
    } else {
        Err("This thread’s starting commit is damaged. Start a new thread to go on.".into())
    }
}

/// Finds the folder of a thread and proves that it is the right one.
///
/// A thread owns a folder, not a branch. The agent may switch, rename, amend or
/// rebase in it, and the user may too, so none of that is an error. What it is
/// on now is in the [`Place`], and whoever publishes it compares that with what
/// the user reviewed.
pub(super) fn validate(target: &Target) -> Result<Place, Unusable> {
    let tree = &target.tree;
    commit_id(&tree.start)?;
    let (project_root, common, subdir) = repository_of(&target.project)?;
    if let Err(e) = target.root.symlink_metadata()
        && e.kind() == std::io::ErrorKind::NotFound
    {
        return Err(Unusable::Gone(gone(target)?));
    }
    let foreign = || {
        Unusable::Other(format!(
            "{} is no longer this thread’s copy of the project. Move it away, and Globe can make the copy again.",
            target.root.display()
        ))
    };
    let root = canonical(&target.root)?;
    let place = Checkout::open(&root).map_err(|why| {
        if why.contains("not a git repository") {
            foreign()
        } else {
            why.into()
        }
    })?;
    // A link could be pointed at any folder at any time.
    if !target.root.is_absolute() || target.root.is_symlink() || root.join(".git").is_symlink() {
        return Err(foreign());
    }
    if root == project_root || !place.linked_at(&root, &common)? {
        return Err(foreign());
    }
    if let Some(sparse) = &tree.sparse {
        sparse.verify(&place)?;
    }
    let locked = read_small(&place.git_dir.join("locked"), 64 * 1024)?;
    if locked.is_some_and(|why| why.trim_ascii_end() == HALF_MADE.as_bytes()) {
        return Err(Unusable::Gone(
            "Globe closed before this thread’s copy was complete. Nobody has worked in it.".into(),
        ));
    }
    // The record is about this folder of the project.
    if subdir != tree.subdir {
        return Err(foreign());
    }
    // The part the thread works in may not lead out of the checkout. A branch
    // without that folder is no reason to stop, and leaves the whole checkout.
    let mut cwd = root.join(&subdir);
    match cwd.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => cwd = root.clone(),
        _ if cwd.is_dir() && canonical(&cwd)? == cwd => {}
        _ => {
            return Err(Unusable::Other(format!(
                "{} is a link or a file on this branch, and the thread works in that folder. Restore the folder, then try again.",
                subdir.display()
            )));
        }
    }
    Ok(Place {
        root,
        cwd,
        branch: place.branch,
        head: place.head,
    })
}

/// The checkout that the user works in themself.
pub(super) fn project_place(project: &Path) -> Result<Place, String> {
    let (root, ..) = repository_of(project)?;
    let checkout = Checkout::open(&root)?;
    Ok(Place {
        root,
        cwd: canonical(project)?,
        branch: checkout.branch,
        head: checkout.head,
    })
}

/// The root of a project's checkout, the repository it belongs to, and where
/// the project is in it. The usual project has its repository in `.git`, which
/// needs no Git process to find.
pub(super) fn repository_of(project: &Path) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let dir = canonical(project)?;
    let marker = checkout_root(&dir).ok_or("The project is no longer in a Git repository.")?;
    let git = marker.join(".git");
    if git.is_dir() {
        let subdir = dir.strip_prefix(marker).expect("marker is an ancestor");
        return Ok((marker.into(), canonical(&git)?, subdir.into()));
    }
    let checkout = Checkout::open(&dir)?;
    Ok((checkout.root, canonical(&checkout.common)?, checkout.subdir))
}

/// Nobody can tell a folder that was moved from one that was deleted, and
/// [`recreate`] makes Git forget the one it had.
fn gone(target: &Target) -> Result<String, String> {
    let branch = last_branch(target);
    let place = target.root.display();
    Ok(if tip(&target.project, &branch)?.is_some() {
        format!(
            "This thread’s folder was deleted or moved. Its branch {branch} is still in the project. Edits that were never committed aren’t on it. If you moved the folder, put it back first, because Git forgets it once Globe makes a new one. It was at {place}."
        )
    } else {
        let newest = base_now(&target.project, &target.tree).ok().flatten();
        let from = match newest.and(target.tree.base.as_ref()) {
            Some(base) => format!("{base} as it is now"),
            None => "the commit the thread started at".to_owned(),
        };
        format!(
            "This thread’s folder was deleted or moved, and the project has no branch {branch} any more. Globe can make both again, from {from}. Commits that were only on that branch aren’t in it. If you moved the folder, put it back first. It was at {place}."
        )
    })
}

/// The commit or tree that a merge ends with.
fn merged(root: &Path, base: &str, current: &str, incoming: &str) -> Result<String, String> {
    if ancestor(root, current, incoming)? {
        return Ok(incoming.to_owned());
    }
    let result = run(
        root,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            current,
            incoming,
        ]
        .map(OsStr::new),
    )?;
    // The merged tree, then the files in conflict.
    let mut fields = result.stdout.split(|b| *b == 0).filter(|s| !s.is_empty());
    let merged = fields.next().unwrap_or_default();
    if result.status.code() == Some(1) {
        let files: Vec<_> = fields.map(|f| Path::new(OsStr::from_bytes(f))).collect();
        return Err(format!(
            "{base} and this thread conflict in {}. Ask the agent to merge {base} into this thread and resolve that, then merge again.",
            name_files(&files)
        ));
    }
    if !result.status.success() {
        return Err(error(&result));
    }
    let merged = std::str::from_utf8(merged).map_err(|_| "Invalid merge tree.")?;
    Ok(merged.to_owned())
}

/// Whether the files stay as they are at `current` if this is merged into it.
pub(super) fn brings_nothing(root: &Path, current: &str, incoming: &str) -> bool {
    let tree = |of: &str| {
        text(
            root,
            &["rev-parse", &format!("{of}^{{tree}}")].map(OsStr::new),
        )
    };
    let Ok(merged) = merged(root, "", current, incoming) else {
        return false;
    };
    tree(current).is_ok_and(|current| tree(&merged) == Ok(current))
}

/// Whether nothing of what happened between two commits is left at `current`, as after a
/// revert: undoing it there changes no file. An older Git can't tell.
pub(super) fn has_nothing_of(root: &Path, current: &str, from: &str, to: &str) -> bool {
    let undo = [
        "merge-tree",
        "--write-tree",
        "--no-messages",
        "--merge-base",
        to,
        current,
        from,
    ];
    let tree = ["rev-parse", &format!("{current}^{{tree}}")];
    let undone = run(root, &undo.map(OsStr::new)).ok();
    let undone = undone.filter(|undone| undone.status.success());
    text(root, &tree.map(OsStr::new)).is_ok_and(|tree| {
        undone.is_some_and(|undone| undone.stdout.trim_ascii() == tree.as_bytes())
    })
}

/// Refuses a merge that conflicts, or that would write over a file of the user's.
fn preflight(root: &Path, base: &str, current: &str, incoming: &str) -> Result<(), String> {
    let merged = merged(root, base, current, incoming)?;
    match in_place_of(root, current, &merged)? {
        own if own.is_empty() => Ok(()),
        own => Err(would_overwrite(&own)),
    }
}

/// The files that Git doesn't know and that going from one commit or tree to another
/// would write over. See [`in_the_way`].
fn in_place_of(root: &Path, from: &str, to: &str) -> Result<Vec<PathBuf>, String> {
    let changed = git(
        root,
        &[
            "diff",
            "--name-status",
            "-z",
            "--diff-filter=AD",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            from,
            to,
            "--",
        ]
        .map(OsStr::new),
    )?;
    let (mut added, mut removed) = (Vec::new(), Vec::new());
    let mut fields = changed.split(|b| *b == 0);
    while let (Some(kind), Some(file)) = (fields.next(), fields.next()) {
        let files = if kind == b"A" {
            &mut added
        } else {
            &mut removed
        };
        files.push(Path::new(OsStr::from_bytes(file)));
    }
    in_the_way(root, &added, &removed)
}

/// What is on disk at the place of a new file, or where one of its folders has
/// to be.
pub(super) fn occupied(root: &Path, file: &Path) -> Option<PathBuf> {
    let mut place = PathBuf::new();
    for part in file {
        place.push(part);
        match root.join(&place).symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
            Ok(meta) if meta.is_dir() && place != file => {}
            _ => return Some(place),
        }
    }
    None
}

/// What stands where these new files would go and that Git doesn't know, so that
/// nothing could bring it back. Git looks for that itself, but in a merge that is
/// no fast-forward it overwrites ignored files, even with --no-overwrite-ignore.
/// `removed` goes away at the same time, such as the old spelling of a name.
pub(super) fn in_the_way(
    root: &Path,
    added: &[&Path],
    removed: &[&Path],
) -> Result<Vec<PathBuf>, String> {
    let places: BTreeSet<_> = added
        .iter()
        .filter_map(|file| occupied(root, file))
        .collect();
    let places: Vec<_> = places.into_iter().collect();
    let identity = |file: &Path| {
        let meta = root.join(file).symlink_metadata().ok()?;
        (!meta.is_dir()).then(|| (meta.dev(), meta.ino()))
    };
    let mut own = Vec::new();
    for places in places.chunks(100) {
        let list = |options: &[&str]| {
            let options = options.iter().map(OsStr::new);
            let paths = places.iter().map(|place| place.as_os_str());
            git(root, &options.chain(paths).collect::<Vec<_>>())
        };
        let known = list(&["ls-files", "-z", "--"])?;
        let unknown = list(&["ls-files", "--others", "-z", "--"])?;
        own.extend(places.iter().filter(|place| {
            let has = |files: &[u8]| {
                let mut files = files.split(|b| *b == 0).map(OsStr::from_bytes);
                files.any(|file| Path::new(file).starts_with(place))
            };
            let leaves = || {
                let here = identity(place);
                here.is_some() && removed.iter().any(|file| identity(file) == here)
            };
            has(&unknown) || !has(&known) && !leaves()
        }));
    }
    Ok(own.into_iter().cloned().collect())
}

pub(super) fn would_overwrite(own: &[PathBuf]) -> String {
    let own: Vec<_> = own.iter().map(PathBuf::as_path).collect();
    format!(
        "This thread adds files where your project folder has its own: {}. Rename or move yours first, so that nothing gets lost.",
        name_files(&own)
    )
}

/// The first few files, for a sentence.
pub(super) fn name_files(files: &[&Path]) -> String {
    let shown = files.iter().take(3).map(|path| path.display().to_string());
    let mut names: Vec<_> = shown.collect();
    if files.len() > names.len() {
        names.push(format!("{} more", files.len() - names.len()));
    }
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

/// A merge into the project's own folder, for [`take_back`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Merged {
    root: PathBuf,
    /// The branch that got it, and the commits it was on before and after.
    base: String,
    before: String,
    after: String,
    /// The thread's branch, and what came from it.
    branch: String,
    incoming: String,
}

impl Merged {
    /// Whether nothing came after it, so that it could still be taken back.
    pub fn is_last(&self) -> bool {
        Checkout::open(&self.root).is_ok_and(|now| now.head.as_ref() == Some(&self.after))
    }
}

/// Merges the thread's branch into its base, in the project's own folder. No file
/// that Git knows has an edit there when this starts, and the folder is as it was
/// if this fails. Files that Git doesn't know stay as they are. Nothing comes back if
/// a hook of the project, or the user meanwhile, went on from there at once. With words
/// for it, the merge is a commit of its own.
pub fn merge(
    target: &Target,
    reviewed: &Changes,
    said: Option<&str>,
    stop: &Stop,
) -> Result<Option<Merged>, String> {
    merge_as(target, reviewed, said, false, stop)
}

/// The same while files are open in the copy that nobody asked to bring along.
pub(super) fn merge_beside(
    target: &Target,
    reviewed: &Changes,
    said: Option<&str>,
    stop: &Stop,
) -> Result<Option<Merged>, String> {
    merge_as(target, reviewed, said, true, stop)
}

fn merge_as(
    target: &Target,
    reviewed: &Changes,
    said: Option<&str>,
    leaves: bool,
    stop: &Stop,
) -> Result<Option<Merged>, String> {
    target.tree.require_full_checkout()?;
    if !matches!(&reviewed.workspace, Workspace::Worktree(here) if here == target) {
        return Err("The repository changed. Review the changes again before merging.".into());
    }
    let base = target.tree.base.as_deref().ok_or(
        "This thread started from a commit without a branch, so there is no branch to merge into.",
    )?;
    let original = Checkout::open(&target.project)?;
    let _lock = lock(&original)?;
    let root = &original.root;
    let ready = || -> Result<([String; 3], BTreeSet<PathBuf>), String> {
        let place = validate(target)?;
        let branch = place.on_branch()?.to_owned();
        if branch == base {
            return Err(format!(
                "This thread is on {base} itself, so there is nothing to merge."
            ));
        }
        let incoming = place.head()?;
        if incoming != reviewed.head || Some(&branch) != reviewed.branch.as_ref() {
            return Err("Thread commits changed. Review the updated diff before merging.".into());
        }
        if !leaves && dirty(&place.root)? {
            return Err("This thread has changes that aren’t committed. Commit or discard them, then merge.".into());
        }
        let checkout = Checkout::open(root)?;
        if checkout.branch.as_deref() != Some(base) {
            return Err(format!(
                "Check out {base} in {} before merging.",
                root.display()
            ));
        }
        let (own, edited): (Vec<_>, Vec<_>) =
            (status(root, &[])?.files.into_iter()).partition(|file| file.kind == '?');
        if !edited.is_empty() {
            let edited: Vec<_> = edited.iter().map(|file| file.path.as_path()).collect();
            return Err(format!(
                "{} has changes that aren’t committed: {}. Commit them or move them away, then merge.",
                root.display(),
                name_files(&edited)
            ));
        }
        let own = own.into_iter().map(|file| file.path).collect();
        Ok(([branch, incoming, checkout.head()?], own))
    };
    let (commits, _) = ready()?;
    let [branch, incoming, current] = &commits;
    // The base dropped a commit that this branch would bring back.
    let start = &target.tree.start;
    if ancestor(root, start, incoming).unwrap_or(false) && !ancestor(root, start, current)? {
        return Err(format!(
            "{base} no longer has the commit this thread started at, and merging would bring it back. Ask the agent to rebase this thread onto {base}."
        ));
    }
    preflight(root, base, current, incoming)?;
    let (now, own) = ready()?;
    if now != commits {
        return Err("A branch changed during the merge check. Try again.".into());
    }
    let words = format!("Merge branch '{branch}'");
    let merged = git_long(
        root,
        &[
            "merge".as_ref(),
            if said.is_some() { "--no-ff" } else { "--ff" }.as_ref(),
            "--commit".as_ref(),
            "--no-squash".as_ref(),
            "--no-edit".as_ref(),
            "--no-autostash".as_ref(),
            "--no-overwrite-ignore".as_ref(),
            "-m".as_ref(),
            said.unwrap_or(&words).as_ref(),
            incoming.as_ref(),
        ],
        stop,
    );
    // Without a refusal, or if only a hook that runs after the merge failed or was
    // stopped.
    if merged.is_ok() || ancestor(root, incoming, "HEAD")? {
        let after = Checkout::open(root)?.head()?;
        let parents = text(root, &["rev-parse", &format!("{after}^@")].map(OsStr::new));
        let parents = parents.unwrap_or_default();
        let only_this = after == *incoming || parents.lines().eq([current, incoming]);
        return Ok(only_this.then(|| Merged {
            root: root.clone(),
            base: base.to_owned(),
            before: current.clone(),
            after,
            branch: branch.clone(),
            incoming: incoming.clone(),
        }));
    }
    let why = merged.err().unwrap_or_default();
    // A hook refused, or the merge was stopped. No file that Git knows had an edit.
    let _ = git(root, &["merge", "--abort"].map(OsStr::new));
    let left = status(root, &[])?.files.into_iter().map(|file| file.path);
    let left: Vec<_> = left.filter(|path| !own.contains(path)).collect();
    Err(if left.is_empty() {
        format!("{why}\nNothing was merged.")
    } else {
        let left: Vec<_> = left.iter().map(PathBuf::as_path).collect();
        format!(
            "{why}\nNothing was merged, but {} has changes now: {}. Look at them before you go on.",
            root.display(),
            name_files(&left)
        )
    })
}

/// Serializes what Globe does to the branch of this checkout. Closing the directory
/// releases the lock.
fn lock(checkout: &Checkout) -> Result<fs::File, String> {
    let lock = fs::File::open(&checkout.git_dir).map_err(|e| e.to_string())?;
    lock.lock()
        .map_err(|e| format!("Cannot lock the project for merge. {e}"))?;
    Ok(lock)
}

/// The same, for what the user does by hand. They needn't wait for a merge whose hooks
/// can take minutes.
pub(super) fn lock_now(project: &Path) -> Result<fs::File, String> {
    let checkout = Checkout::open(project)?;
    let lock = fs::File::open(&checkout.git_dir).map_err(|e| e.to_string())?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(fs::TryLockError::WouldBlock) => Err(
            "Globe is changing this project for another thread right now. Try again in a moment."
                .into(),
        ),
        Err(fs::TryLockError::Error(why)) => Err(why.to_string()),
    }
}

/// Refuses a commit in the user's own checkout that would finish something they began
/// there, or that no branch would have.
pub(super) fn refuse_unfinished(project: &Path) -> Result<(), String> {
    if refuse_in_progress(project)?.branch.is_none() {
        return Err("Your project isn’t on a branch right now, so this commit would be lost once you switch to one. Switch first, or commit in Terminal.".into());
    }
    Ok(())
}

pub(super) fn refuse_in_progress(project: &Path) -> Result<Checkout, String> {
    let checkout = Checkout::open(project)?;
    let began = [
        ("MERGE_HEAD", "a merge"),
        ("rebase-merge", "a rebase"),
        ("rebase-apply", "a rebase"),
        ("CHERRY_PICK_HEAD", "a cherry-pick"),
        ("REVERT_HEAD", "a revert"),
    ];
    let open = began
        .iter()
        .find(|(name, _)| checkout.git_dir.join(name).exists());
    if let Some((_, what)) = open {
        return Err(format!(
            "You are in the middle of {what} in your project. Finish it before committing or switching branches."
        ));
    }
    Ok(checkout)
}

/// Puts the project's folder back to how it was before a merge. The thread keeps its
/// commits. It does nothing if that would lose anything: a newer commit, an edit, what
/// is staged, a file that Git doesn't know, or what others may have already.
pub fn take_back(merged: &Merged, stop: &Stop) -> Result<(), String> {
    let Merged {
        root,
        base,
        branch,
        before,
        incoming,
        after,
    } = merged;
    let _lock = lock(&Checkout::open(root)?)?;
    // Only now, because another thread can have come in while this waited.
    let checkout = Checkout::open(root)?;
    if checkout.branch.as_ref() != Some(base) {
        return Err(format!(
            "Your project is on another branch now. Switch it back to {base}, then undo this."
        ));
    }
    if checkout.head()? != *after {
        return Err(format!(
            "{base} has newer commits, so this can’t be undone here any more. To take it out, ask the agent to revert it with a new commit."
        ));
    }
    let having = |commit: &str| -> Result<Vec<String>, String> {
        let (local, remote) = ("refs/heads", "refs/remotes");
        let args = [
            "for-each-ref",
            "--format=%(refname)",
            "--contains",
            commit,
            local,
            remote,
        ];
        let names = text(root, &args.map(OsStr::new))?;
        Ok(names.lines().map(str::to_owned).collect())
    };
    let (own, thread) = (format!("refs/heads/{base}"), format!("refs/heads/{branch}"));
    // Where the thread itself was pushed, it is only the thread.
    let pushed_thread = format!("/{branch}");
    for name in having(after)? {
        if let Some(name) = name.strip_prefix("refs/remotes/") {
            // The remote's HEAD is another name for one of the others.
            if !name.ends_with(&pushed_thread) && !name.ends_with("/HEAD") {
                return Err(format!(
                    "This was pushed to {name} since, so others may have it already. To take it out, ask the agent to revert it with a new commit. Git then takes the thread’s work for done, so it only comes back if that commit is reverted too."
                ));
            }
        } else if name != own && name != thread {
            let name = name.trim_start_matches("refs/heads/");
            return Err(format!(
                "{name} started from this since, and could no longer be added to {base}. To take this out, ask the agent to revert it with a new commit."
            ));
        }
    }
    let elsewhere = |name: &String| name.starts_with("refs/heads/") && *name != own;
    if !having(incoming)?.iter().any(elsewhere) {
        return Err(format!(
            "The thread’s branch is gone, so {base} is the only place that has this work."
        ));
    }
    let now = status(root, &[])?.files;
    let staged = now.iter().filter(|file| file.area == Area::Staged);
    let staged: Vec<_> = staged.map(|file| file.path.as_path()).collect();
    if !staged.is_empty() {
        return Err(format!(
            "Your project has staged changes, which this would lose: {}. Unstage them, then undo this.",
            name_files(&staged)
        ));
    }
    let brought = files_between(root, before, after)?;
    let edited = now.iter().filter(|file| file.kind != '?');
    let edited = edited.flat_map(Change::paths);
    let edited: BTreeSet<_> = edited.filter(|path| brought.contains(*path)).collect();
    if !edited.is_empty() {
        let edited: Vec<_> = edited.into_iter().collect();
        return Err(format!(
            "You changed {} since. Undo your edits there or move them away, then undo this.",
            name_files(&edited)
        ));
    }
    let own = in_place_of(root, after, before)?;
    if !own.is_empty() {
        let own: Vec<_> = own.iter().map(PathBuf::as_path).collect();
        return Err(format!(
            "Your project has files of its own where older ones would come back: {}. Rename or move yours, then undo this.",
            name_files(&own)
        ));
    }
    // It refuses to touch a file with an edit that Git was told not to look at.
    let reset = ["reset", "--keep", "--end-of-options", before].map(OsStr::new);
    git_long(root, &reset, stop)
        .map(drop)
        .map_err(|why| format!("Nothing was undone, because Git refused. {why}"))
}

/// The files that differ between two commits.
fn files_between(root: &Path, from: &str, to: &str) -> Result<BTreeSet<PathBuf>, String> {
    let args = ["diff", "--name-only", "--no-renames", "-z", from, to, "--"];
    let files = git(root, &args.map(OsStr::new))?;
    let files = files.split(|b| *b == 0).filter(|name| !name.is_empty());
    Ok(files
        .map(|name| PathBuf::from(OsStr::from_bytes(name)))
        .collect())
}
