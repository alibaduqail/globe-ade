//! The sender's side. It reads the checkout, and writes only to a folder of its own.
use super::{
    MAX_BASES, MAX_COMMITS, MAX_CONTENT, MAX_FILES, MAX_PACK, Manifest, SOURCE_CHANGED, TOO_LARGE,
    disk,
    objects::{self, Git, LINK, Moved, SUBMODULE, Version},
};
use crate::{
    git::{
        Workspace,
        command::{LIMIT, Store},
        worktree::{Checkout, Place},
    },
    process::Limit,
    readable::visible,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    path::Path,
};

const FAILED: &str = "Git couldn’t read this thread’s work.";
const UNAVAILABLE: &str =
    "This thread’s checkout isn’t available. Check it on its own computer, then try again.";
const BUSY: &str = "Globe is changing this checkout right now. Try again in a moment.";
const UNSUPPORTED: &str =
    "A thread with a partial checkout or with several repositories can’t move yet.";
const HIDDEN: &str = "Git was told to leave out or ignore changes to some files here. Undo that in Git, then try again.";
const CONFLICT: &str = "Resolve the merge conflicts in this checkout, then try again.";
const UNFINISHED: &str =
    "Finish or abort the merge, rebase or other Git operation in this checkout, then try again.";
const NO_BASE: &str = "Globe found no pushed commit that this work builds on. Push the branch it started from, then try again.";
const TOGETHER: &str = "Some changed files replace a folder of others. Choose them together.";

pub(super) enum Edit {
    Gone,
    /// The mode that Git sees, which the disk can't always tell.
    Mode(String),
    New,
}

/// What Git says has changed.
pub(super) struct Status {
    /// What the index has now for a path that is staged.
    pub staged: BTreeMap<String, Option<Version>>,
    pub work: BTreeMap<String, Edit>,
    /// The index for each path in the other two that it has.
    pub index: BTreeMap<String, Version>,
    /// Repositories inside this one, and names that aren't text.
    pub unmovable: Vec<String>,
    said: Vec<u8>,
}

impl Status {
    pub fn read(git: &Git) -> Result<Self, String> {
        let args = [
            "status",
            "--porcelain=v2",
            "-z",
            "--no-renames",
            "--untracked-files=all",
            "--ignore-submodules=dirty",
        ];
        let said = git.ok(&args, &[], Limit::Complete(LIMIT), FAILED)?;
        let mut status = Self {
            staged: BTreeMap::new(),
            work: BTreeMap::new(),
            index: BTreeMap::new(),
            unmovable: Vec::new(),
            said: Vec::new(),
        };
        for record in said.split(|b| *b == 0) {
            match record {
                [] | [b'#', ..] => {}
                [b'u', ..] => return Err(CONFLICT.into()),
                [b'?', b' ', path @ ..] => match std::str::from_utf8(path) {
                    Ok(path) if !path.ends_with('/') => {
                        status.work.insert(path.into(), Edit::New);
                    }
                    _ => status.unmovable.push(String::from_utf8_lossy(path).into()),
                },
                [b'1', b' ', ..] => status.changed(record)?,
                _ => return Err(FAILED.into()),
            }
        }
        status.said = said;
        Ok(status)
    }

    /// `1 XY sub mH mI mW hH hI path`
    fn changed(&mut self, record: &[u8]) -> Result<(), String> {
        let fields: Vec<_> = record.splitn(9, |b| *b == b' ').collect();
        let [_, &[x, y], sub, _, mode, disk, _, id, path] = fields[..] else {
            return Err(FAILED.into());
        };
        if sub.first() != Some(&b'N') {
            return Err(SUBMODULE.into());
        }
        let Ok(path) = std::str::from_utf8(path) else {
            self.unmovable.push(String::from_utf8_lossy(path).into());
            return Ok(());
        };
        let text = |field| std::str::from_utf8(field).map_err(|_| FAILED);
        let index = Version::parse(text(mode)?, text(id)?)?;
        if x != b'.' {
            self.staged.insert(path.into(), index.clone());
        }
        // A file that is only announced with `add -N` has no version in the index.
        // It moves as a new file.
        if let Some(index) = index {
            self.index.insert(path.into(), index);
        }
        match y {
            b'.' => {}
            b'D' => _ = self.work.insert(path.into(), Edit::Gone),
            _ => {
                _ = self
                    .work
                    .insert(path.into(), Edit::Mode(text(disk)?.into()))
            }
        }
        Ok(())
    }

    fn select(&self, selected: Option<&[String]>) -> Result<BTreeSet<String>, String> {
        let changed: BTreeSet<_> = self.staged.keys().chain(self.work.keys()).collect();
        let chosen: BTreeSet<String> = match selected {
            None => {
                if let Some(path) = self.unmovable.first() {
                    return Err(format!(
                        "{} is another repository or has an unreadable name, so it can’t move. Leave it out.",
                        visible(path)
                    ));
                }
                changed.iter().map(|path| (*path).clone()).collect()
            }
            Some(paths) => {
                let chosen: BTreeSet<_> = paths.iter().cloned().collect();
                if chosen.len() != paths.len() {
                    return Err("Choose each file only once.".into());
                }
                if !chosen.iter().all(|path| changed.contains(path)) {
                    return Err(SOURCE_CHANGED.into());
                }
                chosen
            }
        };
        if chosen.len() > MAX_FILES {
            return Err(TOO_LARGE.into());
        }
        // Git can't have both a file `a` and a file `a/b`.
        for path in &chosen {
            disk::check_path(path)?;
            let left_out = |other: &String| changed.contains(other) && !chosen.contains(other);
            let mut above = path.match_indices('/').map(|(at, _)| path[..at].to_owned());
            let folder = format!("{path}/");
            let mut below = changed
                .range::<String, _>(&folder..)
                .take_while(|other| other.starts_with(&folder));
            if above.any(|other| left_out(&other)) || below.any(|other| left_out(other)) {
                return Err(TOGETHER.into());
            }
        }
        Ok(chosen)
    }
}

/// Changes the paths in Git's temporary index, and returns its tree.
fn tree<'a>(
    git: &Git,
    hash: usize,
    versions: impl Iterator<Item = (&'a String, Option<&'a Version>)>,
) -> Result<String, String> {
    let (mut gone, mut put) = (Vec::new(), Vec::new());
    for (path, version) in versions {
        match version {
            None => {
                gone.extend(format!("0 {}\t{path}", "0".repeat(hash)).bytes());
                gone.push(0);
            }
            Some(Version { mode, id }) => {
                put.extend(format!("{mode} {id}\t{path}").bytes());
                put.push(0);
            }
        }
    }
    // What goes away can be in the way of what comes.
    gone.append(&mut put);
    if !gone.is_empty() {
        let update = ["update-index", "-z", "--index-info"];
        git.ok(&update, &gone, Limit::Complete(4096), FAILED)?;
    }
    git.text(&["write-tree"], FAILED)
}

/// The commits that the other computer needs, the newest of its branch first, and how
/// many build on them.
fn bases(git: &Git, head: &str, start: Option<&str>) -> Result<(Vec<String>, usize), String> {
    let any = |below: &str| {
        let list = ["for-each-ref", "--count=1", "--format=%(objectname)", below];
        git.text(&list, FAILED).map(|found| !found.is_empty())
    };
    let pushed = if any("refs/remotes/origin/")? {
        "--remotes=origin".to_owned()
    } else if any("refs/remotes/")? {
        "--remotes".to_owned()
    } else {
        // Nobody can tell what was pushed. A thread's own commits move, and the other
        // computer says so if it doesn't have the ones before.
        let start = start.unwrap_or(head);
        git.text(&["merge-base", start, head], NO_BASE)?
    };
    let list = ["rev-list", "--boundary", head, "--not", &pushed];
    let list = git.ok(&list, &[], Limit::Complete(1 << 20), TOO_LARGE)?;
    let list = String::from_utf8(list).map_err(|_| FAILED)?;
    let (edge, own): (Vec<_>, Vec<_>) = list.lines().partition(|line| line.starts_with('-'));
    if own.is_empty() {
        return Ok((vec![head.to_owned()], 0));
    }
    let edge: Vec<_> = edge.iter().map(|line| &line[1..]).collect();
    if edge.is_empty() {
        return Err(NO_BASE.into());
    }
    if own.len() > MAX_COMMITS || edge.len() > MAX_BASES {
        return Err(TOO_LARGE.into());
    }
    let newest = [&["merge-base", "--independent"][..], &edge[..]].concat();
    let newest = git.text(&newest, FAILED)?;
    Ok((newest.lines().map(str::to_owned).collect(), own.len()))
}

/// Refuses what Git's list of changes would leave out without a word.
fn complete(git: &Git, place: &Place) -> Result<(), String> {
    let folder = Checkout::open(&place.root)
        .map_err(|_| UNAVAILABLE)?
        .git_dir;
    let open = [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
        "BISECT_LOG",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
    ];
    if open.iter().any(|name| folder.join(name).exists()) {
        return Err(UNFINISHED.into());
    }
    let list = ["ls-files", "-v", "--stage", "-z"];
    let list = git.ok(&list, &[], Limit::Complete(4 * LIMIT), FAILED)?;
    for entry in list.split(|b| *b == 0).filter(|entry| !entry.is_empty()) {
        match entry {
            [b'M', b' ', ..] => return Err(CONFLICT.into()),
            [b'H', b' ', entry @ ..] => {
                let tab = entry.iter().position(|b| *b == b'\t').ok_or(FAILED)?;
                let path: &OsStr = std::os::unix::ffi::OsStrExt::from_bytes(&entry[tab + 1..]);
                // What was done in a submodule is in a repository of its own.
                if entry.starts_with(objects::MODULE.as_bytes())
                    && place
                        .root
                        .join(path)
                        .join(".git")
                        .symlink_metadata()
                        .is_ok()
                {
                    return Err(SUBMODULE.into());
                }
            }
            _ => return Err(HIDDEN.into()),
        }
    }
    Ok(())
}

/// The new versions of the files on disk, now in Globe's folder of objects.
fn store(
    git: &Git,
    root: &Path,
    held: &Path,
    edits: &[(&String, &Edit)],
) -> Result<Vec<Option<Version>>, String> {
    let (root, folder) = (disk::open(root)?, held.canonicalize().map_err(|_| FAILED)?);
    let held = disk::open(&folder)?;
    let mut left = MAX_CONTENT;
    let (mut modes, mut input) = (Vec::new(), String::new());
    for (i, (path, edit)) in edits.iter().enumerate() {
        if matches!(edit, Edit::Gone) {
            modes.push(None);
            continue;
        }
        let (on_disk, bytes) = disk::read(&root, path, left)?.ok_or(SOURCE_CHANGED)?;
        left = left.checked_sub(bytes.len() as u64).ok_or(TOO_LARGE)?;
        let mode = match edit {
            // Without links on this disk, Git writes a file with the name instead.
            Edit::Mode(mode) if mode == LINK || on_disk != LINK => mode.clone(),
            Edit::Mode(_) => return Err(SOURCE_CHANGED.into()),
            _ => on_disk.to_owned(),
        };
        modes.push(Some(mode));
        let name = format!("file-{i}");
        disk::create(&held, name.as_ref(), false, &bytes).map_err(|_| FAILED)?;
        input.push_str(folder.join(name).to_str().ok_or(FAILED)?);
        input.push('\n');
    }
    let ids = if input.is_empty() {
        String::new()
    } else {
        let hash = ["hash-object", "-w", "--no-filters", "--stdin-paths"];
        let ids = git.ok(&hash, input.as_bytes(), Limit::Complete(LIMIT), FAILED)?;
        String::from_utf8(ids).map_err(|_| FAILED)?
    };
    let mut ids = ids.lines();
    modes
        .into_iter()
        .map(|mode| match mode {
            None => Ok(None),
            Some(mode) => Version::parse(&mode, ids.next().ok_or(FAILED)?),
        })
        .collect()
}

pub(super) fn capture(
    workspace: &Workspace,
    selected: Option<&[String]>,
) -> Result<(Manifest, Vec<u8>), String> {
    let start = match workspace {
        Workspace::Project(_) => None,
        Workspace::Worktree(target)
            if target.tree.sparse.is_none() && target.tree.companions.is_empty() =>
        {
            Some(target.tree.start.as_str())
        }
        _ => return Err(UNSUPPORTED.into()),
    };
    let _alone = workspace.alone().map_err(|_| BUSY)?;
    let place = workspace.place().map_err(|_| UNAVAILABLE)?;
    let head = place.head().map_err(|_| UNAVAILABLE)?;
    let own = Git::open(&place.root)?;
    complete(&own, &place)?;
    let status = Status::read(&own)?;
    let chosen = status.select(selected)?;

    let held = tempfile::tempdir().map_err(|_| FAILED)?;
    let store_in = Store::new(&place.root, held.path())
        .map_err(|_| FAILED)?
        .with_new_index(OsStr::new("move"));
    let git = &own.over(&store_in);
    git.text(&["read-tree", &head], FAILED)?;
    let staged = status
        .staged
        .iter()
        .filter(|(path, _)| chosen.contains(*path));
    let index = tree(
        git,
        head.len(),
        staged.map(|(path, version)| (path, version.as_ref())),
    )?;
    let edits: Vec<_> = status
        .work
        .iter()
        .filter(|(path, _)| chosen.contains(*path))
        .collect();
    let versions = store(git, &place.root, held.path(), &edits)?;
    let edited = edits.iter().zip(&versions);
    let files = tree(
        git,
        head.len(),
        edited.map(|((path, _), version)| (*path, version.as_ref())),
    )?;
    let commit = |tree: &str, parent: &str| {
        let commit = ["commit-tree", tree, "-p", parent, "-m", "Globe move"];
        git.text(&commit, FAILED)
    };
    let index = commit(&index, &head)?;
    let snapshot = commit(&files, &index)?;

    let (requires, commits) = bases(git, &head, start)?;
    let moved = Moved::read(git, &head, &index, &snapshot)?;
    objects::weigh(git, &snapshot, &requires)?;
    let base = requires.first().ok_or(NO_BASE)?.clone();
    objects::growth(git, &base, &index)?;
    let mut manifest = Manifest {
        id: String::new(),
        base,
        branch: place.branch.as_deref().map(|name| visible(name).into()),
        commits,
        bytes: moved.files.iter().map(|file| file.bytes).sum(),
        files: moved.files,
        all: selected.is_none(),
        requires,
        snapshot,
        head,
    };
    manifest.id = manifest.digest()?;
    manifest.check()?;
    let pack = pack(git, &manifest)?;

    // What was read belongs together only if nothing changed meanwhile.
    let now = workspace.place().map_err(|_| SOURCE_CHANGED)?;
    if now.root != place.root
        || now.head != place.head
        || now.branch != place.branch
        || Status::read(&own)?.said != status.said
    {
        return Err(SOURCE_CHANGED.into());
    }
    Ok((manifest, pack))
}

fn pack(git: &Git, manifest: &Manifest) -> Result<Vec<u8>, String> {
    let mut input = format!("{}\n", manifest.snapshot);
    for id in &manifest.requires {
        input.push_str(&format!("^{id}\n"));
    }
    let args = [
        "pack-objects",
        "--revs",
        "--thin",
        "--stdout",
        "--delta-base-offset",
        "--quiet",
    ];
    let limit = Limit::Prefix(MAX_PACK + 1);
    let output = git.run(&args, input.as_bytes(), limit)?;
    if output.stdout.len() > MAX_PACK {
        return Err(TOO_LARGE.into());
    }
    if !output.status.success() {
        return Err(FAILED.into());
    }
    Ok(output.stdout)
}
