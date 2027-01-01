//! Git operations for a single thread. Run these on a background thread.
use serde::{Deserialize, Serialize};
use std::{
    fmt, fs,
    path::{Path, PathBuf},
    sync::Arc,
};

pub mod agent_clone;
mod changes;
mod clone;
mod command;
mod files;
pub mod github;
mod guard;
pub mod handoff;
mod history;
mod hooks;
pub mod issues;
mod keep;
pub mod move_checkout;
mod project;
mod repositories;
pub mod rewind;
mod since;
mod worktree;

pub use changes::{
    DIFF_PREVIEW_BYTES, Shown, all_in, base_tip, changes, commit, diff, discard, outside,
    outside_on_branch, preview, push, recheck, stage, unstage,
};
pub use clone::CloneSource;
pub use command::Stop;
pub use files::{Tracked, Untracked, tracked, untracked};
pub use guard::guarded;
pub use history::{HistoryEntry, commit_changes, recent_commits};
pub use hooks::Started;
pub use keep::{Kept, TOO_SLOW, create_from, keep, remove_unused};
pub use project::{Brought, Standing, bring_home, init, installed, standing};
pub use repositories::{Companion, CompanionReview, NestedWorktree, RepositoryStatus};
pub use since::{during_turn, since, turn_patch};
pub use worktree::external;
pub use worktree::{
    Again, CheckoutIdentity, Merged, Pin, RepositoryScope, Restore, SparseCheckout, Start,
    checkout_identity, checkout_root, comparison_pin, create, discover, has_commit, linked_target,
    merge, recreate, take_back,
};
use worktree::{Place, validate};

const OWNER_ONLY: u32 = 0o700;

// Keep credentials opaque even when a repository is shown or shared.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RemoteOrigin(String);

impl RemoteOrigin {
    /// Only the host and repository path belong in a link. SSH ports,
    /// account names and HTTPS credentials remain local.
    pub fn web_url(&self) -> Option<String> {
        let raw = self.0.as_str();
        if raw.contains(['\\', '\r', '\n', '\t']) || raw.trim() != raw {
            return None;
        }
        let url = if let Some(scp) = raw.strip_prefix("git@") {
            let (host, path) = scp.split_once(':')?;
            if host.contains(['@', '/', '#', '?']) || path.starts_with('/') {
                return None;
            }
            url::Url::parse(&format!("ssh://git@{host}/{path}")).ok()?
        } else {
            url::Url::parse(raw).ok()?
        };
        match url.scheme() {
            "https" if url.port().is_none() => {}
            "ssh" if url.username() == "git" && url.password().is_none() => {}
            _ => return None,
        }
        let host = url.domain()?;
        let path = url.path().strip_suffix(".git").unwrap_or(url.path());
        if path.len() <= 1 || path.contains("//") {
            return None;
        }
        Some(format!("https://{host}{path}"))
    }
}

#[cfg(test)]
#[test]
fn a_shared_origin_never_includes_login_details_or_transport_options() {
    for value in [
        "git@github.com:org/code.git",
        "ssh://git@github.com:2222/org/code.git",
        "https://alice:example@github.com/org/code?key=example#private",
    ] {
        let origin = RemoteOrigin(value.into());
        assert_eq!(
            origin.web_url().as_deref(),
            Some("https://github.com/org/code")
        );
        assert_eq!(format!("{origin:?}"), "RemoteOrigin(…)");
    }
    for value in [
        "ssh://other@example.com/org/repo",
        "git@foo@bar:path",
        "/some/local/repo",
        "file:///tmp/path",
        "http://github.com/org/repo",
        "https://github.com:8443/org/code",
    ] {
        assert!(RemoteOrigin(value.into()).web_url().is_none());
    }
}

impl fmt::Debug for RemoteOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RemoteOrigin(…)")
    }
}

pub fn local_origin(root: &Path) -> Option<RemoteOrigin> {
    if !root.join(".git").is_dir() {
        return None;
    }
    let url = command::text(
        root,
        &[
            "config",
            "--local",
            "--no-includes",
            "--get",
            "remote.origin.url",
        ]
        .map(std::ffi::OsStr::new),
    )
    .ok()?;
    (!url.is_empty() && (url.contains(':') || Path::new(&url).is_absolute()))
        .then_some(RemoteOrigin(url))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repository {
    pub root: PathBuf,
    pub branch: Option<String>,
    pub head: String,
    pub branches: Vec<String>,
    pub dirty: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    /// The branch the folder was on when Globe last looked. The agent may
    /// rename it or switch to another one.
    pub branch: String,
    pub base: Option<String>,
    pub start: String,
    pub subdir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sparse: Option<SparseCheckout>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub companions: Vec<Companion>,
    /// A reviewed remote start stays pinned during recovery. The local base
    /// remains available as a merge target.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub from_remote: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub project: PathBuf,
    pub root: PathBuf,
    pub tree: Worktree,
}

/// The folder a thread works in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Workspace {
    /// The project itself, for a thread without a worktree.
    Project(PathBuf),
    Worktree(Target),
    /// A particular checkout selected for review, Git operations or a manual action.
    Repository(Arc<RepositoryScope>),
}

impl From<&Target> for Workspace {
    fn from(target: &Target) -> Self {
        Self::Worktree(target.clone())
    }
}

impl From<&Workspace> for Workspace {
    fn from(place: &Workspace) -> Self {
        place.clone()
    }
}

impl Workspace {
    pub fn repository(path: &Path) -> Result<Self, String> {
        Ok(Self::Repository(Arc::new(RepositoryScope::open(path)?)))
    }

    /// The checkout this is in, proven to be the right one. The project's own is
    /// whatever is there now.
    fn place(&self) -> Result<Place, Unusable> {
        match self {
            Self::Project(path) => worktree::project_place(path).map_err(Unusable::Other),
            Self::Worktree(target) => validate(target),
            Self::Repository(scope) => scope.place().map_err(Unusable::Other),
        }
    }

    /// The project's own folder also gets what threads add to it and give back. While
    /// that goes on, nothing else may change what Git has there, because Git would take
    /// it along or throw it away. A thread's copy is only its own.
    fn alone(&self) -> Result<Option<fs::File>, String> {
        match self {
            Self::Project(path) => worktree::lock_now(path).map(Some),
            Self::Worktree(_) => Ok(None),
            Self::Repository(scope) => worktree::lock_now(&scope.place()?.root).map(Some),
        }
    }

    /// The project that this is, or that it is a copy of.
    fn project(&self) -> &Path {
        match self {
            Self::Project(path) => path,
            Self::Worktree(target) => &target.project,
            Self::Repository(scope) => &scope.root,
        }
    }

    pub fn path(&self) -> PathBuf {
        match self {
            Self::Project(path) => path.clone(),
            Self::Worktree(target) => target.root.join(&target.tree.subdir),
            Self::Repository(scope) => scope.root.clone(),
        }
    }

    /// Checking a worktree runs Git, so do that on a background thread.
    pub fn check(&self) -> Result<Checked, Unusable> {
        Ok(match self {
            Self::Project(path) => Checked {
                folder: path.clone(),
                branch: None,
                head: None,
            },
            Self::Worktree(_) | Self::Repository(_) => self.place()?.checked(),
        })
    }
}

/// A folder that passed [`Workspace::check`] just now. Everything that starts a
/// process takes one, and starting uses it up: the folder can be moved or
/// replaced while the process runs, so a restart checks again. Keep it without
/// `Clone`.
#[derive(Debug, PartialEq, Eq)]
pub struct Checked {
    folder: PathBuf,
    branch: Option<String>,
    head: Option<String>,
}

impl Checked {
    /// A missing project subfolder can fall back to the enclosing checkout.
    pub fn path(&self) -> &Path {
        &self.folder
    }

    pub fn matches_handoff(&self, root: &Path, tree: &Worktree) -> bool {
        self.folder == root
            && self.branch.as_ref() == Some(&tree.branch)
            && self.head.as_ref() == Some(&tree.start)
    }

    pub fn into_path(self) -> PathBuf {
        self.folder
    }

    pub fn head(&self) -> Option<&str> {
        self.head.as_deref()
    }

    /// The branch a worktree is on. Nothing in the middle of a rebase.
    pub fn branch(&self) -> Option<&str> {
        self.branch.as_deref()
    }
}

/// Why a thread's folder can't be used, in words for the user.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unusable {
    /// Nothing is there any more. [`recreate`] brings it back.
    Gone(String),
    Other(String),
}

impl fmt::Display for Unusable {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let (Self::Gone(why) | Self::Other(why)) = self;
        f.write_str(why)
    }
}

impl std::error::Error for Unusable {}

impl From<String> for Unusable {
    fn from(why: String) -> Self {
        Self::Other(why)
    }
}

impl From<Unusable> for String {
    fn from(why: Unusable) -> Self {
        why.to_string()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Area {
    Working,
    Staged,
    Committed,
    /// It isn't as it was at an earlier moment, wherever that change is now. Nothing can be
    /// staged or thrown away here, because the file can also have changes from before.
    Since,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub path: PathBuf,
    /// Where a renamed file was before.
    pub from: Option<PathBuf>,
    pub area: Area,
    /// Git's letter for it, `?` for a new file or `U` for one in conflict.
    pub kind: char,
    /// Nothing for a binary file, or one that is too large to count.
    pub lines: Option<Lines>,
    /// Known to be a binary file.
    pub binary: bool,
    seen: Seen,
}

impl Change {
    /// Takes in what Git counted: nothing, or no lines for a binary file.
    fn count(&mut self, counted: Option<&Option<Lines>>) {
        self.binary = matches!(counted, Some(None));
        self.lines = counted.copied().flatten();
    }

    /// Every path that Git has to be told about.
    fn paths(&self) -> impl Iterator<Item = &Path> {
        self.from.iter().chain([&self.path]).map(PathBuf::as_path)
    }
}

/// How many lines a change adds and removes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Lines {
    pub added: usize,
    pub removed: usize,
}

/// Which content a [`Change`] stands for, so that nobody stages, commits or
/// discards something newer than what was on screen.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seen {
    /// The file and the index entries it was compared against. An untracked
    /// file has none, a tracked file has one, and a conflict has three stages.
    Working(Disk, Vec<IndexEntry>),
    Index(IndexEntry),
    Commits(Arc<Comparison>),
    /// The files at two moments, either of which can be in the past.
    Since(Arc<since::Since>),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct IndexEntry {
    mode: String,
    oid: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Disk {
    /// The file on disk, as far as its size, times and identity tell.
    File {
        size: u64,
        inode: u64,
        mode: u32,
        written: (i64, i64),
        changed: (i64, i64),
    },
    Missing,
    /// The commit a submodule is at.
    Module(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Comparison {
    root: PathBuf,
    from: String,
    to: String,
}

/// A change as it is now, with its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preview {
    pub change: Change,
    /// A unified diff, or why there is none to show.
    pub patch: Result<String, String>,
}

/// What the project lacks of a thread's work. See [`outside`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Outside {
    /// The files that aren't in the project as they are in the thread's copy.
    pub files: usize,
    /// The project had the thread's commits and took them out again. Git still takes them
    /// for merged, so another merge brings nothing.
    pub taken_out: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Changes {
    workspace: Workspace,
    origin: Option<RemoteOrigin>,
    pub head: String,
    /// Nothing while the worktree is on no branch, as in a rebase.
    pub branch: Option<String>,
    /// The base branch has all of the thread's commits.
    pub merged: bool,
    /// Files in conflict come first, then the other unstaged ones, the staged
    /// ones and the committed ones. Each part is sorted by path.
    pub files: Vec<Change>,
    /// The thread's own commits, without what it took in from its base.
    pub commits: usize,
    /// Every file that one of those commits has, also if a later one takes it out
    /// again. A merge brings all of them into the history of the base.
    pub touched: Vec<PathBuf>,
    /// Commits from origin that the base doesn't have here yet. A merge of a thread
    /// that took them in brings them along.
    pub newer: usize,
    pub has_origin: bool,
    /// Staged and committed files that still hold conflict markers.
    pub markers: Vec<(Area, PathBuf)>,
    /// Those of the files that Git runs by itself, and the hooks that the project has.
    pub runs: Started,
}
