//! Move a thread's Git work between two computers that share a project.
//!
//! The sender reviews what would travel, and exports exactly that. The work is
//! one pack: the commits that no remote has, then two commits of Globe's own on
//! top, one for what is staged and one for the files as they are. The receiver
//! makes a new worktree from it, on a new branch. Nothing here contacts a remote,
//! runs a hook or a filter, or changes the sender's checkout.
//!
//! Each of these functions limits its time and memory with [`super::guarded`], so
//! don't call one from inside another guarded job.
use super::{
    Target, Workspace, Worktree,
    command::Store,
    guard::{guarded, read_small},
    worktree::{Checkout, project_place, repository_of, tip},
};
use crate::{process::Limit, readable::visible};
use base64::{Engine as _, prelude::BASE64_STANDARD};
use objects::{Git, Moved, sizes};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    fmt, fs,
    io::{self, Write},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};
use tempfile::TempDir;

mod capture;
mod disk;
mod objects;
#[cfg(test)]
mod tests;

/// A payload is at most 4 MiB of JSON. Base64 makes the pack a third larger, and
/// the list of files gets the rest.
const MAX_PACK: usize = 2560 * 1024;
const MAX_MANIFEST: usize = 512 * 1024;
const MAX_FILES: usize = 2_000;
const MAX_COMMITS: usize = 1_000;
const MAX_BASES: usize = 64;
const MAX_OBJECTS: usize = 20_000;
/// All objects of the pack, without compression.
const MAX_EXPANDED: u64 = 64 << 20;
/// The changed files, staged versions included. They are held in memory.
const MAX_CONTENT: u64 = 32 << 20;
/// What the moved commits may add to the receiver's disk. A tiny pack can name one
/// file many times.
const MAX_GROWTH: u64 = 1 << 30;

const REVIEW_TIME: Duration = Duration::from_secs(2 * 60);
const IMPORT_TIME: Duration = Duration::from_secs(10 * 60);
const LOCK_TIME: Duration = Duration::from_secs(10);

const TOO_LARGE: &str =
    "This work is too large to move. Push the branch, or choose fewer files, then try again.";
const DAMAGED: &str = "The moved work is damaged or incomplete. Start the move again.";
const SOURCE_CHANGED: &str = "The thread’s files or commits changed. Review the move again.";
const NO_PROJECT: &str =
    "Choose a project on this computer that is a Git repository with at least one commit.";
const PROJECT_CHANGED: &str =
    "The project on this computer changed since the move was approved. Review the move again.";
const BAD_ROOT: &str =
    "Choose an absolute path for the moved checkout, in an existing folder outside the project.";
const OCCUPIED: &str = "Something else is already where the moved checkout would go.";
const TOUCHED: &str = "This work has already moved here, and its checkout has changed since.";
const STUCK: &str = "Globe couldn’t clear an unfinished move. Remove its worktree, then try again.";
const CHECKOUT: &str = "Git couldn’t make the moved checkout. Nothing was left behind.";

/// What a move takes along. Show it, and export it once the user agrees.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// The SHA-256 of everything else in here.
    pub id: String,
    /// The newest commit that the other computer needs to have already.
    pub base: String,
    pub head: String,
    /// The sender's branch, for display. The receiver makes its own.
    pub branch: Option<String>,
    /// How many commits travel. They always do, whatever files were chosen.
    pub commits: usize,
    /// Sorted by path.
    pub files: Vec<Entry>,
    /// The size of those files together.
    pub bytes: usize,
    /// Every changed file was chosen, so one that is new since counts as a change.
    all: bool,
    /// Every commit that the work builds on, `base` among them.
    requires: Vec<String>,
    /// The commit that holds the files, on top of the one that holds the index.
    snapshot: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    /// From the root of the checkout.
    pub path: String,
    pub staged: bool,
    pub unstaged: bool,
    /// The index doesn't have it. It can be staged for deletion as well.
    pub untracked: bool,
    pub binary: bool,
    /// The size of the file as it is now, and 0 for a deleted one.
    pub bytes: usize,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Payload {
    pub manifest: Manifest,
    pack: String,
}

impl fmt::Debug for Payload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Payload")
            .field("manifest", &self.manifest.id)
            .field("pack", &format_args!("{} characters", self.pack.len()))
            .finish()
    }
}

/// The receiver's project as it was when the user approved this manifest for it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Destination {
    pub id: String,
}

/// Left in Git's own folder for the new worktree once it is complete. It goes with
/// the worktree.
#[derive(Serialize, Deserialize)]
struct Note {
    destination: String,
    manifest: String,
    branch: String,
    base: Option<String>,
}
const NOTE: &str = "globe-move";

fn digest(value: &impl Serialize) -> Result<String, String> {
    let bytes = serde_json::to_vec(value).map_err(|_| DAMAGED)?;
    Ok(Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn object_id(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

impl Manifest {
    fn digest(&self) -> Result<String, String> {
        let unnamed = Self {
            id: String::new(),
            ..self.clone()
        };
        digest(&("globe-move-1", unnamed))
    }

    /// A manifest can come from another computer, so this looks at all of it
    /// before any of it goes to Git.
    fn check(&self) -> Result<(), String> {
        let ids = [&self.base, &self.head, &self.snapshot];
        let known = |id: &String| object_id(id) && id.len() == self.head.len();
        let bytes = self
            .files
            .iter()
            .try_fold(0usize, |sum, file| sum.checked_add(file.bytes));
        let fits = serde_json::to_vec(self).is_ok_and(|json| json.len() <= MAX_MANIFEST);
        if !fits || self.files.len() > MAX_FILES || self.commits > MAX_COMMITS {
            return Err(TOO_LARGE.into());
        }
        if self.digest()? != self.id
            || !ids.into_iter().chain(&self.requires).all(known)
            || !(1..=MAX_BASES).contains(&self.requires.len())
            || !self.requires.contains(&self.base)
            || self.branch.as_ref().is_some_and(|b| visible(b) != *b)
            || bytes != Some(self.bytes)
            || !self.files.is_sorted_by(|a, b| a.path < b.path)
        {
            return Err(DAMAGED.into());
        }
        self.files
            .iter()
            .try_for_each(|f| disk::check_path(&f.path))
    }
}

/// What would move. Without a selection that is every changed file that Git
/// doesn't ignore.
pub fn review(workspace: &Workspace, selected: Option<&[String]>) -> Result<Manifest, String> {
    guarded(REVIEW_TIME, || capture::capture(workspace, selected)).map(|(manifest, _)| manifest)
}

/// Packs what was reviewed, if the checkout still has exactly that.
pub fn export(workspace: &Workspace, reviewed: &Manifest) -> Result<Payload, String> {
    reviewed.check()?;
    let paths: Vec<_> = reviewed.files.iter().map(|f| f.path.clone()).collect();
    let selected = (!reviewed.all).then_some(paths.as_slice());
    // A file that went back to how it was can't be selected any more.
    let (manifest, pack) = guarded(REVIEW_TIME, || capture::capture(workspace, selected))?;
    if manifest != *reviewed {
        return Err(SOURCE_CHANGED.into());
    }
    Ok(Payload {
        manifest,
        pack: BASE64_STANDARD.encode(pack),
    })
}

/// Run this on the receiving computer, and let the user approve the result.
pub fn destination(project: &Path, manifest: &Manifest) -> Result<Destination, String> {
    manifest.check()?;
    guarded(REVIEW_TIME, || inspect(project, manifest)).map(|(destination, _)| destination)
}

/// The project as it is now, with the branch it is on.
fn inspect(project: &Path, manifest: &Manifest) -> Result<(Destination, Option<String>), String> {
    let (root, common, subdir) = repository_of(project).map_err(|_| NO_PROJECT)?;
    let place = project_place(project).map_err(|_| NO_PROJECT)?;
    let head = place.head().map_err(|_| NO_PROJECT)?;
    if head.len() != manifest.head.len() {
        return Err("The two projects use different Git object formats.".into());
    }
    let wanted: BTreeSet<_> = manifest.requires.iter().cloned().collect();
    let found = sizes(&Git::open(&root)?, &wanted)?;
    for id in &wanted {
        if found.get(id).is_none_or(|(kind, _)| kind != "commit") {
            return Err(format!(
                "The project on this computer doesn’t have commit {} yet. Push it from the other computer if needed, fetch it here, then try again.",
                &id[..12]
            ));
        }
    }
    let folder = fs::metadata(&common).map_err(|_| NO_PROJECT)?;
    let id = digest(&(
        root.as_os_str().as_encoded_bytes(),
        subdir.as_os_str().as_encoded_bytes(),
        common.as_os_str().as_encoded_bytes(),
        (folder.dev(), folder.ino()),
        (&head, &place.branch),
        &manifest.id,
    ))?;
    Ok((Destination { id }, place.branch))
}

/// Makes the worktree at `root`. If that fails, no worktree and no branch is left.
/// Another call with the same arguments returns the same worktree as long as nobody
/// has changed it, and starts over what a crash interrupted.
pub fn import(
    project: &Path,
    root: &Path,
    approved: &Destination,
    payload: &Payload,
) -> Result<Target, String> {
    let manifest = &payload.manifest;
    manifest.check()?;
    if payload.pack.len() > MAX_PACK.div_ceil(3) * 4 {
        return Err(TOO_LARGE.into());
    }
    let pack = BASE64_STANDARD.decode(&payload.pack).map_err(|_| DAMAGED)?;
    guarded(IMPORT_TIME, || {
        let (source, common, subdir) = repository_of(project).map_err(|_| NO_PROJECT)?;
        let root = managed(root, &source, &common)?;
        let _alone = lock(&common)?;
        let git = Git::open(&source)?;
        let received = Received::open(&source, &git, manifest, &pack)?;
        let target = |branch: String, base: Option<String>| Target {
            project: project.to_owned(),
            root: root.clone(),
            tree: Worktree {
                branch,
                base,
                start: manifest.base.clone(),
                subdir: subdir.clone(),
                sparse: None,
                companions: Vec::new(),
                from_remote: false,
            },
        };
        let name = new_branch(&git, &root, approved, manifest)?;
        let worktrees = worktrees(&git)?;
        if let Some(found) = worktrees.iter().find(|w| Path::new(&w.root) == root) {
            if let Some(note) = note(&root, &common)? {
                if note.destination != approved.id || note.manifest != manifest.id {
                    return Err(OCCUPIED.into());
                }
                let target = target(note.branch, note.base);
                received.verify(&target).map_err(|_| TOUCHED)?;
                return Ok(target);
            }
            // Without a note, nobody was told of this worktree.
            if found.branch.as_ref() != Some(&name) || found.head != manifest.head {
                return Err(OCCUPIED.into());
            }
            undo(&git, &root, &name, &manifest.head)?;
        }
        let (now, base) = inspect(project, manifest)?;
        if now != *approved {
            return Err(PROJECT_CHANGED.into());
        }
        let free = match root.symlink_metadata() {
            Ok(info) => {
                info.is_dir()
                    && root
                        .read_dir()
                        .is_ok_and(|mut files| files.next().is_none())
            }
            Err(error) => error.kind() == io::ErrorKind::NotFound,
        };
        if !free {
            return Err(OCCUPIED.into());
        }
        // A crash can leave the branch without its worktree.
        if let Some(at) = tip(&source, &name)? {
            let held = worktrees
                .iter()
                .any(|w| w.branch.as_ref() == Some(&name) && Path::new(&w.root) != root);
            if held || at != manifest.head {
                return Err(OCCUPIED.into());
            }
            delete_branch(&git, &name, &at)?;
        }
        git.ok(&INDEX_PACK, &pack, Limit::Complete(4096), DAMAGED)?;
        let target = target(name, base);
        received
            .make(&git, &target)
            .and_then(|()| leave_note(&target, approved, manifest))
            .inspect_err(|_| {
                let _ = undo(&git, &root, &target.tree.branch, &manifest.head);
            })?;
        Ok(target)
    })
}

/// Checks the objects and their links while it writes the pack.
const INDEX_PACK: [&str; 4] = ["index-pack", "--stdin", "--fix-thin", "--strict"];

/// A pack that turned out to hold what its manifest says. Until then it is in a
/// folder of its own, and the project has none of it.
struct Received<'a> {
    manifest: &'a Manifest,
    moved: Moved,
    index: String,
    _held: TempDir,
}

impl<'a> Received<'a> {
    fn open(root: &Path, git: &Git, manifest: &'a Manifest, pack: &[u8]) -> Result<Self, String> {
        let objects = match pack.get(..12) {
            Some([b'P', b'A', b'C', b'K', 0, 0, 0, 2, count @ ..]) => {
                u32::from_be_bytes(count.try_into().map_err(|_| DAMAGED)?)
            }
            _ => return Err(DAMAGED.into()),
        };
        if pack.len() > MAX_PACK || objects as usize > MAX_OBJECTS {
            return Err(TOO_LARGE.into());
        }
        let held = tempfile::tempdir().map_err(|_| CHECKOUT)?;
        let store = Store::new(root, held.path()).map_err(|_| CHECKOUT)?;
        let git = &git.over(&store);
        git.ok(&INDEX_PACK, pack, Limit::Complete(4096), DAMAGED)?;

        let Manifest {
            base,
            head,
            snapshot,
            requires,
            ..
        } = manifest;
        let parents = ["rev-list", "--parents", "--max-count=2", snapshot];
        let parents = git.text(&parents, DAMAGED)?;
        let index = parents
            .lines()
            .next()
            .and_then(|line| line.strip_prefix(snapshot.as_str())?.strip_prefix(' '))
            .filter(|id| object_id(id))
            .ok_or(DAMAGED)?
            .to_owned();
        if parents != format!("{snapshot} {index}\n{index} {head}") {
            return Err(DAMAGED.into());
        }
        let mut count = vec!["rev-list", "--count", head, "--not"];
        count.extend(requires.iter().map(String::as_str));
        if git.text(&count, DAMAGED)? != manifest.commits.to_string() {
            return Err(DAMAGED.into());
        }
        git.text(&["merge-base", "--is-ancestor", base, head], DAMAGED)?;
        objects::weigh(git, snapshot, requires)?;
        objects::growth(git, base, &index)?;
        let moved = Moved::read(git, head, &index, snapshot)?;
        if moved.files != manifest.files {
            return Err(DAMAGED.into());
        }
        Ok(Self {
            manifest,
            moved,
            index,
            _held: held,
        })
    }

    fn make(&self, git: &Git, target: &Target) -> Result<(), String> {
        let root = target.root.to_str().ok_or(BAD_ROOT)?;
        // Git fills the folder only after its settings for this worktree are known.
        let add = [
            "worktree",
            "add",
            "--quiet",
            "--no-track",
            "--no-checkout",
            "-b",
            &target.tree.branch,
            "--",
            root,
            &self.manifest.head,
        ];
        git.text(&add, CHECKOUT)?;
        let tree = format!("{}^{{tree}}", self.index);
        let fill = [
            "read-tree",
            "-m",
            "-u",
            "--no-sparse-checkout",
            "--no-recurse-submodules",
            &tree,
        ];
        Git::open(&target.root)?.text(&fill, CHECKOUT)?;
        disk::apply(&target.root, &self.moved.work, &self.moved.contents).map_err(|_| CHECKOUT)?;
        self.verify(target)
    }

    /// The worktree is on the moved commit, and its index and files are the
    /// sender's. Any other change is somebody's work.
    fn verify(&self, target: &Target) -> Result<(), String> {
        let place = Workspace::from(target).place().map_err(|_| CHECKOUT)?;
        if place.head.as_ref() != Some(&self.manifest.head)
            || place.branch.as_ref() != Some(&target.tree.branch)
        {
            return Err(CHECKOUT.into());
        }
        let git = Git::open(&place.root)?;
        let status = capture::Status::read(&git)?;
        let staged = self.moved.staged.iter().map(|(path, c)| (path, &c.new));
        if !status.staged.iter().eq(staged) || !status.unmovable.is_empty() {
            return Err(CHECKOUT.into());
        }
        let folder = disk::open(&place.root)?;
        for (path, change) in &self.moved.work {
            let found = disk::read(&folder, path, MAX_CONTENT)?;
            let expected = change.new.as_ref().map(|new| {
                let bytes = self.moved.contents.get(&new.id);
                (new.mode.as_str(), bytes.map_or(&[][..], Vec::as_slice))
            });
            if found.as_ref().map(|(mode, bytes)| (*mode, &bytes[..])) != expected {
                return Err(CHECKOUT.into());
            }
        }
        // Line-end rules can make Git call a file changed that is as committed.
        for path in status.work.keys() {
            if self.moved.work.contains_key(path) {
                continue;
            }
            let version = status.index.get(path).ok_or(CHECKOUT)?;
            let wanted = BTreeSet::from([version.id.clone()]);
            let bytes = objects::contents(&git, &wanted)?.remove(&version.id);
            let found = disk::read(&folder, path, MAX_CONTENT)?;
            if found.as_ref().map(|(mode, bytes)| (*mode, bytes))
                != bytes.as_ref().map(|bytes| (version.mode.as_str(), bytes))
            {
                return Err(CHECKOUT.into());
            }
        }
        Ok(())
    }
}

/// Where the worktree goes, without a link on the way.
fn managed(root: &Path, project: &Path, common: &Path) -> Result<PathBuf, String> {
    let plain = root
        .components()
        .all(|part| matches!(part, Component::RootDir | Component::Normal(_)));
    let (Some(parent), Some(name)) = (root.parent(), root.file_name()) else {
        return Err(BAD_ROOT.into());
    };
    if !root.is_absolute() || !plain || root.to_str().is_none() {
        return Err(BAD_ROOT.into());
    }
    let root = parent.canonicalize().map_err(|_| BAD_ROOT)?.join(name);
    if root.starts_with(project) || project.starts_with(&root) || root.starts_with(common) {
        return Err(BAD_ROOT.into());
    }
    Ok(root)
}

/// The lock that Globe holds wherever it adds a worktree to this repository.
fn lock(common: &Path) -> Result<fs::File, String> {
    let lock = fs::File::open(common).map_err(|_| NO_PROJECT)?;
    let started = Instant::now();
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_TIME => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                return Err(
                    "Globe is changing this project for another thread right now. Try again in a moment."
                        .into(),
                );
            }
        }
    }
}

/// The same name for the same approval and folder, so that a retry knows what an
/// interrupted import left.
fn new_branch(
    git: &Git,
    root: &Path,
    approved: &Destination,
    manifest: &Manifest,
) -> Result<String, String> {
    let id = digest(&(
        &approved.id,
        &manifest.id,
        root.as_os_str().as_encoded_bytes(),
    ))?;
    let from = manifest.branch.as_deref().unwrap_or_default();
    let from = from.rsplit('/').next().unwrap_or_default();
    let words: Vec<_> = from
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    let mut words = words.join("-");
    words.truncate(40);
    let words = match words.trim_end_matches('-') {
        "" => "moved",
        words => words,
    };
    // Git can't have both `globe` and `globe/task`.
    let taken = [
        "for-each-ref",
        "--ignore-case",
        "--format=%(refname:lstrip=2)",
        "refs/heads/globe",
    ];
    let taken = git.text(&taken, NO_PROJECT)?;
    let taken = taken.lines().any(|name| name.eq_ignore_ascii_case("globe"));
    let between = if taken { '-' } else { '/' };
    Ok(format!("globe{between}{words}-{}", &id[..10]))
}

struct Listed {
    root: String,
    head: String,
    branch: Option<String>,
}

fn worktrees(git: &Git) -> Result<Vec<Listed>, String> {
    let list = ["worktree", "list", "--porcelain", "-z"];
    let list = git.ok(&list, &[], Limit::Complete(4 << 20), NO_PROJECT)?;
    let list = String::from_utf8_lossy(&list);
    let field = |entry: &str, name: &str| {
        let mut fields = entry.split('\0');
        fields.find_map(|field| field.strip_prefix(name).map(str::to_owned))
    };
    Ok(list
        .split("\0\0")
        .filter_map(|entry| {
            Some(Listed {
                root: field(entry, "worktree ")?,
                head: field(entry, "HEAD ").unwrap_or_default(),
                branch: field(entry, "branch refs/heads/"),
            })
        })
        .collect())
}

/// The note of a complete worktree at `root`, if it is one of this repository.
fn note(root: &Path, common: &Path) -> Result<Option<Note>, String> {
    let Ok(checkout) = Checkout::open(root) else {
        return Ok(None);
    };
    if checkout.root != root || checkout.common.canonicalize().ok().as_deref() != Some(common) {
        return Ok(None);
    }
    let Some(bytes) = read_small(&checkout.git_dir.join(NOTE), 64 * 1024).map_err(|_| OCCUPIED)?
    else {
        return Ok(None);
    };
    // A note is written in one step, so a damaged one is not from an interruption.
    serde_json::from_slice(&bytes)
        .map(Some)
        .map_err(|_| OCCUPIED.into())
}

fn leave_note(target: &Target, approved: &Destination, manifest: &Manifest) -> Result<(), String> {
    let folder = Checkout::open(&target.root).map_err(|_| CHECKOUT)?.git_dir;
    let note = Note {
        destination: approved.id.clone(),
        manifest: manifest.id.clone(),
        branch: target.tree.branch.clone(),
        base: target.tree.base.clone(),
    };
    let write = || -> io::Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(&folder)?;
        file.write_all(&serde_json::to_vec(&note)?)?;
        file.as_file().sync_all()?;
        file.persist(folder.join(NOTE))?;
        fs::File::open(&folder)?.sync_all()
    };
    write().map_err(|_| CHECKOUT.into())
}

fn delete_branch(git: &Git, name: &str, at: &str) -> Result<(), String> {
    let name = format!("refs/heads/{name}");
    git.text(&["update-ref", "-d", &name, at], STUCK).map(drop)
}

/// Takes out a worktree that no thread knows of yet, with its branch.
fn undo(git: &Git, root: &Path, branch: &str, head: &str) -> Result<(), String> {
    // Git refuses a folder that a crash left without its `.git` file. It is empty.
    let _ = fs::remove_dir(root);
    let path = root.to_str().ok_or(BAD_ROOT)?;
    // Twice, because Git locks a worktree while it makes it.
    let remove = ["worktree", "remove", "--force", "--force", "--", path];
    let _ = git.text(&remove, STUCK);
    let _ = delete_branch(git, branch, head);
    let listed = worktrees(git)?;
    if listed.iter().any(|w| Path::new(&w.root) == root) || root.symlink_metadata().is_ok() {
        return Err(STUCK.into());
    }
    Ok(())
}
