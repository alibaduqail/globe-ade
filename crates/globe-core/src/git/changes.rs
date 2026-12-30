use super::{
    Area, Change, Changes, Comparison, Disk, IndexEntry, Lines, Outside, Preview, Seen, Stop,
    Target, Workspace,
    command::{
        LIMIT, capture_to, error, git, lines, run, run_hooked, run_to, saved, stoppable, succeeded,
        tail, text,
    },
    guard,
    hooks::{self, Hooks, Started},
    keep::PATIENCE,
    since::{Since, in_project},
    worktree::{
        Checkout, ancestor, brings_nothing, has_nothing_of, name_files, occupied,
        refuse_unfinished, tip,
    },
};
use crate::process::Limit;
use rustix::fs::OFlags;
use std::{
    collections::{BTreeSet, HashMap, HashSet},
    ffi::OsStr,
    fs,
    io::{ErrorKind, Read},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
    process::Output,
    sync::Arc,
};

mod preview;
#[cfg(test)]
mod tests;

pub use preview::{Shown, preview};

const DIFF: [&str; 4] = diff_options("--ignore-submodules=none");

const fn diff_options(modules: &'static str) -> [&'static str; 4] {
    ["--no-ext-diff", "--no-textconv", modules, "--no-color"]
}

#[derive(Clone, Copy)]
struct Inspection<'a> {
    root: &'a Path,
    selected: bool,
}

impl<'a> Inspection<'a> {
    fn new(root: &'a Path, workspace: &Workspace) -> Self {
        Self {
            root,
            selected: matches!(workspace, Workspace::Repository(_)),
        }
    }

    fn modules(self) -> &'static str {
        if self.selected {
            "--ignore-submodules=dirty"
        } else {
            "--ignore-submodules=none"
        }
    }

    fn run(self, args: &[&OsStr]) -> Result<Output, String> {
        if self.selected && guard::left().is_none() {
            super::repositories::inspect(self.root, args)
        } else {
            run(self.root, args)
        }
    }

    fn git(self, args: &[&OsStr]) -> Result<Vec<u8>, String> {
        succeeded(self.run(args)?, args)
    }
}

/// What `git status` says about a checkout at one moment.
pub(super) struct Status {
    head: String,
    pub branch: Option<String>,
    pub files: Vec<Change>,
}

impl Status {
    fn staged(&self) -> impl Iterator<Item = &Change> {
        self.files.iter().filter(|file| file.area == Area::Staged)
    }

    fn conflicts(&self) -> Vec<&Path> {
        let conflicts = self.files.iter().filter(|file| file.kind == 'U');
        conflicts.map(|file| file.path.as_path()).collect()
    }
}

/// Beyond this many paths, looking at everything takes no longer.
const FEW: usize = 100;

/// These paths, to look at nothing else. Nothing means everything, which takes
/// several times longer in a large repository.
fn only(files: &[Change]) -> Vec<&Path> {
    let paths: Vec<_> = files.iter().flat_map(Change::paths).collect();
    if paths.len() > FEW { Vec::new() } else { paths }
}

fn with_paths<'a>(args: &[&'a str], only: &[&'a Path]) -> Vec<&'a OsStr> {
    let paths = only.iter().map(|path| path.as_os_str());
    args.iter().copied().map(OsStr::new).chain(paths).collect()
}

pub(super) fn status(root: &Path, only: &[&Path]) -> Result<Status, String> {
    status_for(
        Inspection {
            root,
            selected: false,
        },
        only,
    )
}

fn status_for(read: Inspection<'_>, only: &[&Path]) -> Result<Status, String> {
    let root = read.root;
    let args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--find-renames",
        read.modules(),
        "--untracked-files=all",
        "--",
    ];
    let output = read.git(&with_paths(&args, only))?;
    let invalid = || "Invalid Git status record.".to_owned();
    let (mut head, mut branch) = (String::new(), None);
    let (mut files, mut deleted) = (Vec::new(), HashMap::new());
    let mut records = output.split(|&b| b == 0).filter(|r| !r.is_empty());
    while let Some(record) = records.next() {
        let words = |count| record.splitn(count, |&b| b == b' ').collect::<Vec<_>>();
        let change = |area, kind: u8, path: &[u8], seen| Change {
            path: OsStr::from_bytes(path).into(),
            from: None,
            area,
            kind: char::from(kind),
            lines: None,
            binary: false,
            seen,
        };
        let working = |kind: u8, path: &[u8], module, index| {
            let disk = on_disk(root, Path::new(OsStr::from_bytes(path)), module);
            change(Area::Working, kind, path, Seen::Working(disk, index))
        };
        let word = |word: &[u8]| String::from_utf8_lossy(word).into_owned();
        let entry = |mode, oid| IndexEntry {
            mode: word(mode),
            oid: word(oid),
        };
        match record[0] {
            b'#' => match words(3)[..] {
                [_, b"branch.oid", oid] if oid != b"(initial)" => head = word(oid),
                [_, b"branch.head", name] if name != b"(detached)" => branch = Some(word(name)),
                _ => {}
            },
            b'?' => files.push(working(b'?', &record[2..], false, vec![])),
            // u XY sub m1 m2 m3 mW h1 h2 h3 path
            b'u' => match words(11)[..] {
                [_, _, sub, m1, m2, m3, _, h1, h2, h3, path] => {
                    let stages = vec![entry(m1, h1), entry(m2, h2), entry(m3, h3)];
                    files.push(working(b'U', path, sub.starts_with(b"S"), stages));
                }
                _ => return Err(invalid()),
            },
            // 1 XY sub mH mI mW hH hI path, and for a rename
            // 2 XY sub mH mI mW hH hI score path NUL old path
            b'1' | b'2' => {
                let renamed = record[0] == b'2';
                let words = words(if renamed { 10 } else { 9 });
                let [_, &[x, y], sub, _, mode, _, _, oid, .., path] = words[..] else {
                    return Err(invalid());
                };
                let old = match renamed {
                    true => Some(records.next().ok_or_else(invalid)?),
                    false => None,
                };
                if x != b'.' {
                    // Nobody has to know what a new file was copied from.
                    let kind = if x == b'C' { b'A' } else { x };
                    let seen = Seen::Index(entry(mode, oid));
                    let old = old.filter(|_| x == b'R');
                    files.push(Change {
                        from: old.map(|old| OsStr::from_bytes(old).into()),
                        ..change(Area::Staged, kind, path, seen)
                    });
                }
                match (y, old) {
                    (b'.', _) => {}
                    // Only after git add --intent-to-add.
                    (b'R', Some(old)) => {
                        files.push(working(b'A', path, false, vec![]));
                        files.push(working(b'D', old, false, vec![entry(mode, oid)]));
                    }
                    (b'C', Some(_)) => files.push(working(b'A', path, false, vec![])),
                    _ => {
                        let index = entry(mode, oid);
                        if y == b'D' {
                            deleted.insert(OsStr::from_bytes(path), index.clone());
                        }
                        files.push(working(y, path, sub.starts_with(b"S"), vec![index]));
                    }
                }
            }
            _ => return Err(invalid()),
        }
    }
    join_moved(read, &mut files, &deleted);
    sort(&mut files);
    Ok(Status {
        head,
        branch,
        files,
    })
}

fn sort(files: &mut [Change]) {
    let part = |file: &Change| match file.area {
        Area::Working if file.kind == 'U' => 0,
        Area::Working => 1,
        Area::Staged => 2,
        Area::Committed | Area::Since => 3,
    };
    files.sort_by(|a, b| (part(a), &a.path).cmp(&(part(b), &b.path)));
}

/// Git sees a file that was moved and not staged yet as one that is gone and a
/// new one. This makes one change of the two if the content is the same.
fn join_moved(
    read: Inspection<'_>,
    files: &mut Vec<Change>,
    deleted: &HashMap<&OsStr, IndexEntry>,
) {
    if deleted.is_empty() {
        return;
    }
    let new = files.iter().filter(|file| {
        // Every empty file has the same content.
        file.kind == '?'
            // hash-object would follow a link out of this checkout.
            && matches!(file.seen, Seen::Working(Disk::File { size: 1.., mode, .. }, _) if mode & 0o170000 == 0o100000)
    });
    let new: Vec<_> = new.map(|file| file.path.clone()).collect();
    if new.is_empty() || new.len() > FEW {
        return;
    }
    let paths: Vec<_> = new.iter().map(PathBuf::as_path).collect();
    // A link or a file that can't be read stays apart.
    let Ok(found) = read.git(&with_paths(&["hash-object", "--"], &paths)) else {
        return;
    };
    let found = String::from_utf8_lossy(&found);
    let mut left: Vec<_> = deleted.iter().collect();
    left.sort();
    for (path, content) in new.iter().zip(found.lines()) {
        let Some(change) = files.iter().position(|f| f.kind == '?' && f.path == *path) else {
            continue;
        };
        let Seen::Working(Disk::File { mode, .. }, index) = &mut files[change].seen else {
            continue;
        };
        let mode = match (*mode & 0o170000, *mode & 0o111) {
            (0o100000, 0) => "100644",
            (0o100000, _) => "100755",
            _ => continue,
        };
        let Some(old) = left
            .iter()
            .position(|(_, was)| was.mode == mode && was.oid == content)
        else {
            continue;
        };
        let (old, entry) = left.remove(old);
        index.push(entry.clone());
        let old = PathBuf::from(old);
        files[change].kind = 'R';
        files[change].from = Some(old.clone());
        files.retain(|f| f.area != Area::Working || f.kind != 'D' || f.path != old);
    }
}

/// Reads `--numstat -z`: added, removed and path, with tabs between them. For a
/// rename the path is empty, and the old and the new one follow. A binary file
/// has no lines.
fn numstat(output: &[u8]) -> HashMap<&Path, Option<Lines>> {
    let mut counts = HashMap::new();
    let mut fields = output.split(|&b| b == 0);
    while let Some(field) = fields.next() {
        let mut parts = field.splitn(3, |&b| b == b'\t');
        let mut number = || std::str::from_utf8(parts.next()?).ok()?.parse().ok();
        let (added, removed) = (number(), number());
        let path = match parts.next() {
            Some(b"") => fields.nth(1),
            path => path,
        };
        if let Some(path) = path {
            // A binary file has dashes for numbers.
            let lines = added.zip(removed);
            let lines = lines.map(|(added, removed)| Lines { added, removed });
            counts.insert(Path::new(OsStr::from_bytes(path)), lines);
        }
    }
    counts
}

/// Counts the lines of what isn't committed.
fn count(read: Inspection<'_>, files: &mut [Change], only: &[&Path]) -> Result<(), String> {
    for (area, cached) in [(Area::Working, None), (Area::Staged, Some("--cached"))] {
        let counted = |f: &Change| f.area == area && !matches!(f.kind, '?' | 'U');
        if !files.iter().any(counted) {
            continue;
        }
        let args = ["--numstat", "-z", "--find-renames"];
        let options = diff_options(read.modules());
        let args = [&["diff"], &options[..], &args, cached.as_slice(), &["--"]].concat();
        let output = read.git(&with_paths(&args, only))?;
        let counts = numstat(&output);
        for file in files.iter_mut().filter(|f| counted(f)) {
            match (area, file.kind) {
                (Area::Working, 'R') => file.lines = Some(Lines::default()),
                _ => file.count(counts.get(file.path.as_path())),
            }
        }
    }
    // Git doesn't count these. Reading a few thousand files would take too long.
    let mut room = match guard::left() {
        Some(_) => Room {
            file: FAR_FILE,
            all: FAR_FILES,
        },
        None => Room {
            file: DIFF_PREVIEW_BYTES as u64,
            all: u64::MAX,
        },
    };
    for file in files.iter_mut().filter(|f| f.kind == '?').take(1000) {
        let lines = new_lines(&read.root.join(&file.path), &mut room);
        file.count(lines.as_ref());
    }
    Ok(())
}

/// How much of the new files may be read to count their lines.
struct Room {
    file: u64,
    all: u64,
}

/// What that is for another device.
const FAR_FILE: u64 = 1024 * 1024;
const FAR_FILES: u64 = 16 * 1024 * 1024;

/// Nothing for what isn't counted, and no lines for a binary file.
fn new_lines(file: &Path, room: &mut Room) -> Option<Option<Lines>> {
    // It may be something else by now than what Git listed.
    let file = guard::open(file, OFlags::NOFOLLOW)?;
    let size = file.metadata().ok()?.len();
    if size > room.file.min(room.all) {
        return None;
    }
    let mut text = Vec::new();
    file.take(room.file.min(room.all))
        .read_to_end(&mut text)
        .ok()?;
    room.all -= text.len() as u64;
    let added = text.split_inclusive(|&b| b == b'\n').count();
    Some((!text.contains(&0)).then_some(Lines { added, removed: 0 }))
}

fn on_disk(root: &Path, path: &Path, module: bool) -> Disk {
    let file = root.join(path);
    match file.symlink_metadata() {
        // Git says why it can't use a file that nobody can read.
        Err(_) => Disk::Missing,
        Ok(meta) if meta.is_dir() && module => {
            Disk::Module(text(&file, &["rev-parse", "HEAD"].map(OsStr::new)).unwrap_or_default())
        }
        Ok(meta) => Disk::File {
            size: meta.size(),
            inode: meta.ino(),
            mode: meta.mode(),
            written: (meta.mtime(), meta.mtime_nsec()),
            changed: (meta.ctime(), meta.ctime_nsec()),
        },
    }
}

/// The commit that the thread's own work is counted from, and whether the base
/// branch has all of that work.
///
/// That is where the branch last met its base, here or on origin: a thread that
/// merges or rebases takes in other people's commits, and those aren't its work.
/// Once the base has everything, the two meet at the thread's own last commit.
/// Then it is where they met before the base took it in.
fn fork(root: &Path, target: &Target, head: &str) -> Result<(String, bool), String> {
    let start = &target.tree.start;
    let begun = || Ok((start.clone(), false));
    let Some(base) = target.tree.base.as_ref().filter(|_| head != start) else {
        return begun();
    };
    let (local, remote) = (
        format!("refs/heads/{base}"),
        format!("refs/remotes/origin/{base}"),
    );
    let format = "--format=%(objectname) %(refname)";
    let bases = text(
        root,
        &["for-each-ref", format, &local, &remote].map(OsStr::new),
    )?;
    let bases: Vec<_> = bases.lines().filter_map(|l| l.split_once(' ')).collect();
    let commits: Vec<_> = bases.iter().map(|(commit, _)| *commit).collect();
    // A base that was reset can have met the branch before the thread began.
    let since_start = |met: String| -> Result<String, String> {
        let before = met != *start
            && ancestor(root, start, head).unwrap_or(false)
            && !ancestor(root, start, &met)?;
        Ok(if before { start.clone() } else { met })
    };
    match meeting(root, head, &commits)? {
        None => return begun(),
        Some(met) if met != head => return Ok((since_start(met)?, false)),
        Some(met) if only_caught_up(root) => return Ok((met, false)),
        Some(_) => {}
    }
    let mut merged = false;
    let mut before = Vec::new();
    for (commit, name) in &bases {
        if ancestor(root, head, commit)? {
            merged |= *name == local;
            before.extend(base_before(root, name, head));
        } else {
            before.push((*commit).to_owned());
        }
    }
    let before: Vec<_> = before.iter().map(String::as_str).collect();
    let earlier = meeting(root, head, &before)?;
    Ok(match earlier {
        Some(met) => (since_start(met)?, merged),
        None => (start.clone(), merged),
    })
}

/// The best commit that the branch shares with these, if there is one.
fn meeting(root: &Path, head: &str, bases: &[&str]) -> Result<Option<String>, String> {
    if bases.is_empty() {
        return Ok(None);
    }
    let args = [&["merge-base", head], bases].concat();
    let met = run(root, &args.iter().map(OsStr::new).collect::<Vec<_>>())?;
    match met.status.code() {
        Some(0) => Ok(Some(
            String::from_utf8_lossy(&met.stdout).trim_end().to_owned(),
        )),
        Some(1) => Ok(None),
        _ => Err(error(&met)),
    }
}

/// Where a base branch was before it took in this commit, if Git still knows.
fn base_before(root: &Path, base: &str, head: &str) -> Option<String> {
    let args = ["log", "--walk-reflogs", "-n", "200", "--format=%H", base];
    let tips = git(root, &args.map(OsStr::new)).ok()?;
    let tips = String::from_utf8(tips).ok()?;
    let tips: Vec<_> = tips.lines().collect();
    // The newest tips have it and the older ones don't.
    let since = tips.partition_point(|tip| ancestor(root, head, tip).unwrap_or(false));
    tips.get(since).map(|&tip| tip.to_owned())
}

/// Whether the branch got to its commit by taking in its base, with nothing of
/// its own on top. The commits alone don't tell that from a base that took in
/// the branch, but Git notes how each worktree got where it is.
fn only_caught_up(root: &Path) -> bool {
    let args = ["log", "--walk-reflogs", "-n", "20", "--format=%gs", "HEAD"];
    let Ok(steps) = git(root, &args.map(OsStr::new)) else {
        return false;
    };
    let steps = String::from_utf8_lossy(&steps);
    let last = steps.lines().find(|step| {
        // These two moved to a branch and to nowhere.
        !step.starts_with("checkout: ") && *step != "reset: moving to HEAD"
            // What came before tells whether a rebase had anything to move.
            && !(step.contains(" (finish): ") && !step.starts_with("commit"))
    });
    last.is_some_and(|step| {
        !step.starts_with("commit")
            && (step.ends_with(": Fast-forward")
                || step.contains(" (start): ")
                || step.starts_with("reset: "))
    })
}

/// Use the original local objects for the list and for every later preview.
pub(super) fn local_git(root: &Path, args: &[&OsStr], stop: &Stop) -> Result<Vec<u8>, String> {
    if guard::left().is_some() {
        return git(root, args);
    }
    let mut cmd = saved(root, args, None);
    // Grafts can rewrite parents even with replacement objects disabled.
    cmd.env("GIT_GRAFT_FILE", "/dev/null");
    succeeded(stoppable(&mut cmd, "Git", PATIENCE, stop)?, args)
}

pub(super) fn committed_files(
    root: &Path,
    from: &str,
    to: &str,
    stop: &Stop,
) -> Result<Vec<Change>, String> {
    let read = |range: &[&str]| local_git(root, &list_between(range, from, to), stop);
    let output = read(&LISTED).or_else(|why| {
        // A partial clone can lack blobs. A phone can still list their names
        // without asking the repository to fetch them.
        if guard::left().is_some() {
            read(&["--raw", "-z", "--no-renames"])
        } else {
            Err(why)
        }
    })?;
    let commits = Arc::new(Comparison {
        root: root.to_owned(),
        from: from.to_owned(),
        to: to.to_owned(),
    });
    listed(&output, Area::Committed, &Seen::Commits(commits)).map(|(files, _)| files)
}

/// The files that differ between two moments of a copy.
pub(super) fn between(
    root: &Path,
    since: &Arc<Since>,
    stop: &Stop,
) -> Result<(Vec<Change>, usize), String> {
    // Detect renames across the whole copy. A pathspec here would present
    // a move from a private path outside the project as an ordinary addition.
    let args = list_between(&LISTED, &since.then, &since.now);
    let output = since.git(root, &args, stop)?;
    listed(&output, Area::Since, &Seen::Since(since.clone()))
}

const LISTED: [&str; 4] = ["--raw", "--numstat", "-z", "--find-renames"];

fn list_between<'a>(range: &[&'a str], from: &'a str, to: &'a str) -> Vec<&'a OsStr> {
    let ends = ["--end-of-options", from, to, "--"];
    with_paths(
        &[
            &["diff", "--submodule=short", "--no-relative"],
            &DIFF[..],
            range,
            &ends,
        ]
        .concat(),
        &[],
    )
}

fn listed(output: &[u8], area: Area, seen: &Seen) -> Result<(Vec<Change>, usize), String> {
    let mut files = Vec::new();
    let mut omitted = 0;
    let mut rest = output;
    let field = |rest: &mut &[u8]| {
        let end = rest.iter().position(|&b| b == 0)?;
        let field = &rest[..end];
        *rest = &rest[end + 1..];
        Some(PathBuf::from(OsStr::from_bytes(field)))
    };
    // First comes a record for each file that ends with its letter. After them
    // come the counts.
    while rest.starts_with(b":") {
        let mut next = || field(&mut rest).ok_or("Missing path in Git diff.");
        let record = next()?;
        let record = record.to_string_lossy();
        let kind = record.rsplit(' ').next().and_then(|s| s.chars().next());
        let kind = kind.ok_or("Missing status in Git diff.")?;
        let first = next()?;
        let (from, path) = match kind {
            'R' => (Some(first), next()?),
            _ => (None, first),
        };
        if let Seen::Since(since) = seen
            && let Some(target) = since.saved_target()
        {
            let to = in_project(target, &path);
            let was = from.as_deref().map_or(to, |old| in_project(target, old));
            if !to && !was {
                continue;
            }
            // The current file says nothing about an earlier link. Never
            // include link targets or gitlinks in a saved file preview.
            let mut modes = record.trim_start_matches(':').split(' ');
            let regular = |mode: Option<&str>| matches!(mode, Some("000000" | "100644" | "100755"));
            if !to || !was || !regular(modes.next()) || !regular(modes.next()) {
                omitted += 1;
                continue;
            }
        }
        files.push(Change {
            path,
            from,
            area,
            kind,
            lines: None,
            binary: false,
            seen: seen.clone(),
        });
    }
    let counts = numstat(rest);
    for file in &mut files {
        file.count(counts.get(file.path.as_path()));
    }
    sort(&mut files);
    Ok((files, omitted))
}

const MARKERS: [&str; 2] = ["^<<<<<<< ", "^>>>>>>> "];

/// The files that differ here and hold conflict markers. `diff` says what to
/// compare, and `source` where the newer side is.
fn marked(root: &Path, diff: &[&str], source: &str) -> Result<Vec<PathBuf>, String> {
    if guard::left().is_some() {
        return Ok(Vec::new());
    }
    let touched = format!("-G{}|{}", MARKERS[0], MARKERS[1]);
    let find = ["--name-only", "-z", "--no-renames", &touched];
    let args = [&["diff"], &DIFF[..], &find, diff, &["--"]].concat();
    let touched = git(root, &args.iter().map(OsStr::new).collect::<Vec<_>>())?;
    let paths = touched.split(|&b| b == 0).filter(|path| !path.is_empty());
    let mut files = Vec::new();
    // Usually there are none. A line that was removed counts as touched.
    for path in paths.take(20).map(OsStr::from_bytes) {
        let mut object = std::ffi::OsString::from(source);
        object.push(":");
        object.push(path);
        let object = [OsStr::new("cat-file"), "blob".as_ref(), &object];
        if git(root, &object).is_ok_and(|text| holds_markers(&text)) {
            files.push(path.into());
        }
    }
    Ok(files)
}

fn holds_markers(text: &[u8]) -> bool {
    MARKERS.iter().all(|marker| {
        let marker = &marker.as_bytes()[1..];
        text.split(|&b| b == b'\n')
            .any(|line| line.starts_with(marker))
    })
}

fn push_origin(root: &Path) -> Option<super::RemoteOrigin> {
    let args = ["remote", "get-url", "--push", "--all", "origin"].map(OsStr::new);
    let urls = text(root, &args).ok()?;
    // Never silently send one approved push to multiple destinations.
    (!urls.is_empty() && !urls.contains(['\n', '\r'])).then_some(super::RemoteOrigin(urls))
}

/// Lists the changes of a copy, with the commits of its thread. In the project's own
/// folder nobody can tell whose commits those are, so it has only what isn't
/// committed.
pub fn changes(place: impl Into<Workspace>) -> Result<Changes, String> {
    let place = place.into();
    let root = &place.place()?.root;
    let read = Inspection::new(root, &place);
    let Status {
        head,
        branch,
        mut files,
    } = status_for(read, &[])?;
    count(read, &mut files, &[])?;
    let mut markers = staged_markers(root, &files)?;
    let (mut commits, mut merged) = (0, false);
    let (mut touched, mut newer) = (Vec::new(), 0);
    // A branch without a commit has none to compare.
    if let Workspace::Worktree(target) = &place
        && !head.is_empty()
    {
        let (from, has_all) = fork(root, target, &head)?;
        if from != head {
            merged = has_all;
            let range = format!("{from}..{head}");
            let count = ["rev-list", "--count", "--end-of-options", &range, "--"];
            commits = text(root, &count.map(OsStr::new))?
                .parse()
                .map_err(|_| "Invalid Git commit count.")?;
            touched = files_in(root, &range)?;
            newer = newer_than_base(root, target, &from)?;
            files.extend(committed_files(root, &from, &head, &Stop::default())?);
            let committed = marked(root, &[&from, &head], &head)?;
            markers.extend(committed.into_iter().map(|path| (Area::Committed, path)));
        }
    }
    let origin = guard::left().is_none().then(|| push_origin(root)).flatten();
    let mut changes = Changes {
        workspace: place.clone(),
        head,
        branch,
        merged,
        files,
        commits,
        touched,
        newer,
        has_origin: origin.is_some(),
        origin,
        markers,
        runs: Started::default(),
    };
    if guard::left().is_none() {
        changes.runs = Hooks::of(place.project())?.among(changes.unmerged());
    }
    Ok(changes)
}

impl Changes {
    /// What the thread did that isn't merged.
    pub fn unmerged(&self) -> impl Iterator<Item = &Change> {
        let files = self.files.iter();
        files.filter(|file| file.area != Area::Committed || !self.merged)
    }
}

/// The commit that the thread's base branch is at. A branch that has another name now
/// is most likely the one the project is on.
pub fn base_tip(target: &Target) -> Result<String, String> {
    let base = target.tree.base.as_deref();
    match base.map(|base| tip(&target.project, base)).transpose()? {
        Some(Some(base)) => Ok(base),
        _ => Checkout::open(&target.project)?.head(),
    }
}

/// What the project lacks of a thread's work. That goes by what is in the files, because
/// work can come in as another commit, as GitHub makes one, and go out again.
pub fn outside(target: &Target, work: &Changes) -> Result<Outside, String> {
    let root = &target.root;
    let paths = |of: &dyn Fn(&Change) -> bool| -> BTreeSet<&Path> {
        let files = work.files.iter().filter(|file| of(file));
        files.map(|file| file.path.as_path()).collect()
    };
    let new = paths(&|file| file.kind == '?');
    let mut open = paths(&|file| file.area != Area::Committed && file.kind != '?');
    let mut committed = paths(&|file| file.area == Area::Committed);
    committed.retain(|path| !open.contains(path) && !new.contains(path));
    if new.is_empty() && open.is_empty() && committed.is_empty() {
        return Ok(Outside::default());
    }
    let base = base_tip(target)?;
    // The files as they are on disk, against the base.
    let mut args = vec!["diff", "--name-only", "--no-renames", "-z"];
    args.extend(DIFF);
    args.extend([base.as_str(), "--"]);
    let args: Vec<_> = args.into_iter().map(OsStr::new).collect();
    let differ = git(root, &args)?;
    let differ = differ.split(|&b| b == 0);
    let differ: HashSet<_> = differ
        .map(|name| Path::new(OsStr::from_bytes(name)))
        .collect();
    open.retain(|path| differ.contains(path));
    committed.retain(|path| differ.contains(path));
    let mut taken_out = false;
    if !committed.is_empty() {
        if work.merged {
            let (from, _) = fork(root, target, &work.head)?;
            taken_out = has_nothing_of(root, &base, &from, &work.head);
        }
        // The project can have changed the same files since.
        if !taken_out && (work.merged || brings_nothing(root, &base, &work.head)) {
            committed.clear();
        }
    }
    let same = same_as_in(root, &base, &new)?;
    Ok(Outside {
        files: open.len() + committed.len() + new.len() - same,
        taken_out,
    })
}

/// [`outside`] for a thread whose folder is gone. What was committed is still on its
/// branch, and the thread can have it back.
pub fn outside_on_branch(target: &Target) -> Result<usize, String> {
    let project = &target.project;
    let Some(head) = tip(project, &target.tree.branch)? else {
        return Ok(0);
    };
    let base = base_tip(target)?;
    if ancestor(project, &head, &base)? || brings_nothing(project, &base, &head) {
        return Ok(0);
    }
    let from = text(project, &["merge-base", &base, &head].map(OsStr::new))?;
    let names = |range: [&str; 2]| -> Result<BTreeSet<Vec<u8>>, String> {
        let mut args = vec!["diff", "--name-only", "--no-renames", "-z"];
        args.extend(DIFF);
        args.extend(range);
        args.push("--");
        let args: Vec<_> = args.into_iter().map(OsStr::new).collect();
        let names = git(project, &args)?;
        let names = names.split(|b| *b == 0).filter(|name| !name.is_empty());
        Ok(names.map(<[u8]>::to_vec).collect())
    };
    let (changed, differ) = (names([&from, &head])?, names([&base, &head])?);
    Ok(changed.intersection(&differ).count())
}

/// Whether everything in a thread's copy is committed, and that commit is in the pull
/// request whose newest one is `head`.
pub fn all_in(target: &Target, work: &Changes, head: &str) -> bool {
    let open = work.files.iter().any(|file| file.area != Area::Committed);
    // The commits that somebody added on GitHub may not be here.
    let pushed = work
        .branch
        .as_ref()
        .map(|name| format!("refs/remotes/origin/{name}"));
    let later = [Some(head.to_owned()), pushed].into_iter().flatten();
    !open
        && (work.head == head
            || later
                .into_iter()
                .any(|later| ancestor(&target.root, &work.head, &later).unwrap_or(false)))
}

/// How many of these files, which Git doesn't know here, are in that commit as they are.
fn same_as_in(root: &Path, commit: &str, files: &BTreeSet<&Path>) -> Result<usize, String> {
    // So many are what a program made, and nobody looks at their number.
    if files.len() > 1000 {
        return Ok(0);
    }
    let files: Vec<_> = files.iter().copied().collect();
    let mut same = 0;
    for files in files.chunks(100) {
        let known = git(root, &with_paths(&["ls-tree", "-z", commit, "--"], files))?;
        for entry in known.split(|&b| b == 0) {
            // The mode, the kind, the content's name, and the path behind a tab.
            let Some(tab) = entry.iter().position(|&b| b == b'\t') else {
                continue;
            };
            let there = entry[..tab].split(|&b| b == b' ').next_back();
            let path = Path::new(OsStr::from_bytes(&entry[tab + 1..]));
            let here = git(root, &with_paths(&["hash-object", "--"], &[path]));
            same += usize::from(here.is_ok_and(|here| Some(here.trim_ascii()) == there));
        }
    }
    Ok(same)
}

/// The files that some commit of the range adds or changes.
fn files_in(root: &Path, range: &str) -> Result<Vec<PathBuf>, String> {
    let args = [
        "log",
        "--format=",
        "--name-only",
        "--no-renames",
        "--diff-filter=d",
        "-z",
        "--end-of-options",
        range,
        "--",
    ];
    let names = git(root, &args.map(OsStr::new))?;
    // Between two commits there is an empty line as well.
    let names = names.split(|&b| b == 0 || b == b'\n');
    let names = names.filter(|name| !name.is_empty());
    let names: BTreeSet<_> = names
        .map(|name| Path::new(OsStr::from_bytes(name)))
        .collect();
    Ok(names.into_iter().map(Path::to_owned).collect())
}

/// How many commits up to `from` the base lacks here.
fn newer_than_base(root: &Path, target: &Target, from: &str) -> Result<usize, String> {
    let Some(base) = &target.tree.base else {
        return Ok(0);
    };
    let base = format!("refs/heads/{base}");
    if git(
        root,
        &["rev-parse", "--verify", "--quiet", &base].map(OsStr::new),
    )
    .is_err()
    {
        return Ok(0);
    }
    let without = format!("^{base}");
    let count = [
        "rev-list",
        "--count",
        "--end-of-options",
        from,
        &without,
        "--",
    ];
    let count = text(root, &count.map(OsStr::new))?;
    count
        .parse()
        .map_err(|_| "Invalid Git commit count.".into())
}

fn staged_markers(root: &Path, files: &[Change]) -> Result<Vec<(Area, PathBuf)>, String> {
    if files.iter().all(|file| file.area != Area::Staged) {
        return Ok(Vec::new());
    }
    let staged = marked(root, &["--cached"], "")?;
    Ok(staged
        .into_iter()
        .map(|path| (Area::Staged, path))
        .collect())
}

/// The list after something was done to these files. It looks only at them, so
/// that a click doesn't wait for a search through all of a large repository.
/// Nothing on the list is trusted for that: whatever acts on it looks again.
pub fn recheck(
    place: impl Into<Workspace>,
    before: &Changes,
    files: &[Change],
) -> Result<Changes, String> {
    let place = place.into();
    let root = &place.place()?.root;
    // Staged on their own, two of these can now be one rename.
    let pairs = before.files.iter().filter(|file| {
        file.area == Area::Staged && matches!(file.kind, 'A' | 'D' | 'R')
            || file.area == Area::Working && file.kind == 'D'
    });
    let paths: HashSet<_> = files.iter().chain(pairs).flat_map(Change::paths).collect();
    let only: Vec<_> = paths.iter().copied().collect();
    if before.workspace != place || only.is_empty() || only.len() > FEW {
        return changes(&place);
    }
    let read = Inspection::new(root, &place);
    let mut now = status_for(read, &only)?;
    if now.head != before.head || now.branch != before.branch {
        return changes(&place);
    }
    count(read, &mut now.files, &only)?;
    // Git takes a path to mean everything below it as well.
    let looked = |file: &Change| {
        let mut above = file.paths().flat_map(Path::ancestors);
        file.area != Area::Committed && above.any(|path| paths.contains(path))
    };
    let mut files = now.files;
    files.extend(before.files.iter().filter(|file| !looked(file)).cloned());
    sort(&mut files);
    let mut markers = staged_markers(root, &files)?;
    let committed = before.markers.iter().filter(|(a, _)| *a == Area::Committed);
    markers.extend(committed.cloned());
    Ok(Changes {
        files,
        markers,
        ..before.clone()
    })
}

/// Finds the changes as they are now, and refuses what Git would do more with
/// than the list says. An old selection can now name a directory or a different
/// change, and Git takes a directory to mean everything in it.
fn current(read: Inspection<'_>, files: &[Change], area: Area) -> Result<Vec<Change>, String> {
    let now = status_for(read, &only(files))?.files;
    let listed: HashSet<_> = files.iter().flat_map(Change::paths).collect();
    let inside_another = now.iter().find(|other| {
        other.area == area
            && !listed.contains(other.path.as_path())
            && other.path.ancestors().skip(1).any(|p| listed.contains(p))
    });
    if inside_another.is_some() {
        return Err("This path includes other changes. Review them in Git.".into());
    }
    let mut found = HashMap::new();
    for change in now.into_iter().filter(|change| change.area == area) {
        found.insert((change.path.clone(), change.kind), change);
    }
    let mut fresh = Vec::new();
    for file in files {
        let now = found
            .remove(&(file.path.clone(), file.kind))
            .filter(|now| file.area == area && now.from == file.from)
            .ok_or("This change is out of date. Refresh changes and try again.")?;
        if area == Area::Working {
            supported(read.root, &now)?;
        }
        fresh.push(now);
    }
    Ok(fresh)
}

/// Only files, links and submodules can be shown and staged. No parent folder
/// may be a link, or Globe would reach outside the checkout.
fn supported(root: &Path, change: &Change) -> Result<(), String> {
    let mut path = root.to_owned();
    let mut parts = change.path.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err("Expected a relative Git file path.".into());
        };
        path.push(name);
        let last = parts.peek().is_none();
        let meta = match path.symlink_metadata() {
            Ok(meta) => meta,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.to_string()),
        };
        let fits = if last {
            meta.is_file()
                || meta.is_symlink()
                || matches!(change.seen, Seen::Working(Disk::Module(_), _))
        } else {
            meta.is_dir()
        };
        if !fits && last && meta.is_dir() {
            return Err(format!(
                "{} is a Git repository of its own. Move it away or add it to .gitignore.",
                change.path.display()
            ));
        }
        if !fits {
            return Err("Only files, links and submodules are supported.".into());
        }
    }
    Ok(())
}

/// Refuses content that the user has not seen.
fn unchanged(files: &[Change], now: &[Change], what: &str) -> Result<(), String> {
    match files
        .iter()
        .zip(now)
        .find(|(old, new)| old.seen != new.seen)
    {
        Some((file, _)) => Err(format!(
            "{} changed after it was shown. Review it again before {what}.",
            file.path.display()
        )),
        None => Ok(()),
    }
}

/// Shows a change as it is now. Stage or discard the one that comes back.
pub fn diff(place: impl Into<Workspace>, change: &Change) -> Result<Preview, String> {
    let place = place.into();
    let root = &place.place()?.root;
    let read = Inspection::new(root, &place);
    let mut change = now(read, &place, change)?;
    let patch = patch(read, &mut change);
    Ok(Preview { change, patch })
}

fn now(read: Inspection<'_>, workspace: &Workspace, change: &Change) -> Result<Change, String> {
    if let Seen::Commits(commits) = &change.seen
        && read.root != commits.root
    {
        return Err("This comparison belongs to another checkout.".into());
    }
    if let Seen::Since(since) = &change.seen {
        since.check(workspace, change)?;
    }
    if matches!(change.area, Area::Committed | Area::Since) {
        return Ok(change.clone());
    }
    Ok(current(read, std::slice::from_ref(change), change.area)?.remove(0))
}

/// The most text that a diff shows.
pub const DIFF_PREVIEW_BYTES: usize = 2 * 1024 * 1024;
const PREVIEW_LINES: usize = 50_000;

fn patch(read: Inspection<'_>, change: &mut Change) -> Result<String, String> {
    if let Some((lines, patch)) = without_git(read.root, change)? {
        change.lines = Some(lines);
        return Ok(patch);
    }
    let bytes = raw(read, change, Limit::Complete(LIMIT))?;
    let (counts, patch) =
        split(&bytes).ok_or("No patch is available. Refresh changes and try again.")?;
    change.count(numstat(counts).values().next());
    change.binary = is_binary(counts);
    if change.binary || patch.contains(&0) {
        return Err("This isn’t a text file, so there are no lines to show.".into());
    }
    if patch.len() > DIFF_PREVIEW_BYTES || patch.split(|&b| b == b'\n').count() > PREVIEW_LINES {
        return Err("This change is too large to show here.".into());
    }
    let patch = std::str::from_utf8(without_note(change, patch)?)
        .map_err(|_| "This text isn’t in UTF-8, so Globe can’t show it.")?;
    Ok(patch.to_owned())
}

/// The diff of what Git isn't asked for.
fn without_git(root: &Path, change: &Change) -> Result<Option<(Lines, String)>, String> {
    let file = root.join(&change.path);
    if change.kind == '?' && file.is_symlink() {
        // diff --no-index can follow a link out of the checkout.
        let to = fs::read_link(&file).map_err(|e| e.to_string())?;
        let to = to.to_str().ok_or("This link is not UTF-8 text.")?;
        let count = to.lines().count();
        let lines = to.replace('\n', "\n+");
        let patch = format!(
            "new file mode 120000\n--- /dev/null\n+++ b/{}\n@@ -0,0 +1,{count} @@\n+{lines}\n\\ No newline at end of file\n",
            change.path.display()
        );
        let lines = Lines {
            added: count,
            removed: 0,
        };
        return Ok(Some((lines, patch)));
    }
    // The content is the same, or these would be two changes.
    let moved = change.area == Area::Working && change.kind == 'R';
    Ok(moved.then(|| (Lines::default(), String::new())))
}

/// What Git says about one change, for [`split`].
fn raw(read: Inspection<'_>, change: &Change, limit: Limit) -> Result<Vec<u8>, String> {
    let root = read.root;
    let untracked = change.kind == '?';
    let mut args = vec!["diff"];
    if untracked {
        args.push("--no-index");
    }
    args.extend(diff_options(read.modules()));
    let saved = matches!(&change.seen, Seen::Since(since) if since.saved_target().is_some());
    // A deletion can leave a directory at the very same path. Limit the patch to
    // that deletion instead of also showing the new files under the directory.
    let filter = saved.then(|| format!("--diff-filter={}", change.kind));
    if let Some(filter) = &filter {
        args.push(filter);
    }
    args.push(if saved && change.from.is_none() {
        "--no-renames"
    } else {
        "--find-renames"
    });
    args.extend(["--numstat", "-z", "--patch", "--full-index"]);
    match &change.seen {
        Seen::Index(..) => args.push("--cached"),
        Seen::Commits(commits) => args.extend([
            "--submodule=short",
            "--end-of-options",
            &commits.from,
            &commits.to,
        ]),
        Seen::Since(since) => args.extend([
            "--submodule=short",
            "--no-relative",
            "--end-of-options",
            &since.then,
            &since.now,
        ]),
        // A plain diff against this side, with the markers as added lines.
        _ if change.kind == 'U' => args.push("--ours"),
        _ => {}
    }
    args.push("--");
    let mut args: Vec<_> = args.into_iter().map(OsStr::new).collect();
    let relative = Path::new(".").join(&change.path);
    if untracked {
        // A file named "-" otherwise means stdin to diff --no-index.
        args.extend(["/dev/null".as_ref(), relative.as_os_str()]);
    } else if let Seen::Since(since) = &change.seen {
        for path in change.paths() {
            args.push(
                path.strip_prefix(&since.prefix)
                    .map_err(|_| "The repository changed.")?
                    .as_os_str(),
            );
        }
    } else {
        args.extend(change.paths().map(Path::as_os_str));
    }
    if let Seen::Since(since) = &change.seen {
        let bytes = since.git(root, &args, &Stop::default())?;
        if saved {
            // With a smaller path set Git can pair renames differently.
            let (counts, _) = split(&bytes).ok_or("Git couldn’t isolate this saved change.")?;
            let names = counts.splitn(3, |&b| b == b'\t').nth(2).unwrap_or_default();
            let names = names.strip_prefix(b"\0").unwrap_or(names);
            let paths = names.split(|&b| b == 0).map(OsStr::from_bytes);
            let expected = change
                .paths()
                .filter_map(|path| path.strip_prefix(&since.prefix).ok());
            if !paths.eq(expected.map(Path::as_os_str)) {
                return Err("Git couldn’t isolate this saved change.".into());
            }
        }
        return Ok(bytes);
    }
    let output = if guard::left().is_some() {
        run_to(root, &args, limit)?
    } else if matches!(change.seen, Seen::Commits(_)) {
        let mut cmd = super::command::saved(root, &args, None);
        cmd.env("GIT_GRAFT_FILE", "/dev/null");
        capture_to(&mut cmd, "Git", PATIENCE, &Stop::default(), limit)?
    } else if read.selected {
        read.run(&args)?
    } else {
        run_to(root, &args, limit)?
    };
    // Git can't write on once enough of it is read.
    let enough = matches!(limit, Limit::Prefix(most) if output.stdout.len() == most);
    if !(enough || output.status.success() || untracked && output.status.code() == Some(1)) {
        return Err(error(&output));
    }
    Ok(output.stdout)
}

/// The counts, and the unified patch after them.
fn split(output: &[u8]) -> Option<(&[u8], &[u8])> {
    // A double NUL separates the two.
    let separator = output.windows(2).position(|pair| pair == b"\0\0")?;
    Some((&output[..separator], &output[separator + 2..]))
}

fn is_binary(counts: &[u8]) -> bool {
    counts.split(|&b| b == 0).any(|r| r.starts_with(b"-\t-\t"))
}

/// The patch without the line before it that says the file is in conflict.
fn without_note<'a>(change: &Change, patch: &'a [u8]) -> Result<&'a [u8], String> {
    if change.kind != 'U' {
        return Ok(patch);
    }
    match patch.iter().position(|&b| b == b'\n') {
        Some(end) if end + 1 < patch.len() => Ok(&patch[end + 1..]),
        _ => Err("One side deleted this file and the other changed it. Keep the file or delete it, then stage it.".into()),
    }
}

/// Runs a Git command on these paths, in as many parts as the system allows.
fn on_paths(root: &Path, command: &[&str], files: &[Change]) -> Result<(), String> {
    let mut rest = files;
    while !rest.is_empty() {
        let mut args: Vec<_> = command.iter().map(OsStr::new).collect();
        args.push("--".as_ref());
        let mut room = 128 * 1024;
        while let Some((file, others)) = rest.split_first() {
            let length: usize = file.paths().map(|path| path.as_os_str().len() + 1).sum();
            if length > room && args.len() > command.len() + 1 {
                break;
            }
            room = room.saturating_sub(length);
            args.extend(file.paths().map(Path::as_os_str));
            rest = others;
        }
        git(root, &args)?;
    }
    Ok(())
}

/// Stages these unstaged changes, if each is still as it was shown.
pub fn stage(place: impl Into<Workspace>, files: &[Change]) -> Result<(), String> {
    let place = place.into();
    let _alone = place.alone()?;
    let root = &place.place()?.root;
    let read = Inspection::new(root, &place);
    let now = current(read, files, Area::Working)?;
    unchanged(files, &now, "staging it")?;
    for file in files {
        if file.kind == 'U' && still_marked(&root.join(&file.path))? {
            return Err(format!(
                "{} still has conflict markers. Resolve the conflict, then stage it.",
                file.path.display()
            ));
        }
    }
    on_paths(root, &["add"], files)?;
    for file in files {
        let Seen::Working(disk, _) = &file.seen else {
            return Err("Only unstaged changes can be staged.".into());
        };
        let module = matches!(disk, Disk::Module(_));
        // Something wrote the file in the middle of that.
        if on_disk(root, &file.path, module) != *disk {
            return Err(format!(
                "{} changed while it was being staged. Review what is staged before you commit.",
                file.path.display()
            ));
        }
        // A submodule stages the commit it is at, and nothing else in it.
        if module
            && status_for(read, &[&file.path])?
                .files
                .iter()
                .any(|left| left.area == Area::Working)
        {
            return Err(format!(
                "{} has changes of its own that aren’t committed. Commit them in that folder first.",
                file.path.display()
            ));
        }
    }
    Ok(())
}

fn still_marked(file: &Path) -> Result<bool, String> {
    if !file.symlink_metadata().is_ok_and(|meta| meta.is_file()) {
        return Ok(false);
    }
    let mut text = Vec::new();
    fs::File::open(file)
        .and_then(|mut file| file.read_to_end(&mut text))
        .map_err(|e| format!("Globe can’t read {}. {e}", file.display()))?;
    Ok(holds_markers(&text))
}

/// Takes these staged changes out of the next commit, if each is still as it
/// was shown. The files stay as they are.
pub fn unstage(place: impl Into<Workspace>, files: &[Change]) -> Result<(), String> {
    let place = place.into();
    let _alone = place.alone()?;
    let root = &place.place()?.root;
    let now = current(Inspection::new(root, &place), files, Area::Staged)?;
    unchanged(files, &now, "unstaging it")?;
    on_paths(root, &["restore", "--staged"], files)
}

/// Throws away an unstaged change for good, if it is still as it was shown. A
/// new file is deleted, and one that moved goes back.
pub fn discard(place: impl Into<Workspace>, change: &Change) -> Result<(), String> {
    if change.area != Area::Working || !matches!(change.kind, 'M' | 'D' | 'T' | 'R' | '?') {
        return Err("Only unstaged edits, deletions and new files can be discarded.".into());
    }
    let place = place.into();
    let _alone = place.alone()?;
    let root = &place.place()?.root;
    let change = std::slice::from_ref(change);
    let now = current(Inspection::new(root, &place), change, Area::Working)?;
    unchanged(change, &now, "discarding it")?;
    let [change] = change else { unreachable!() };
    if matches!(change.seen, Seen::Working(Disk::Module(_), _)) {
        return Err(format!(
            "{} is a submodule. Discard its changes in that folder.",
            change.path.display()
        ));
    }
    if let Some(from) = &change.from {
        // Git would replace it, with all that is in it and that nobody was shown.
        if let Some(other) = occupied(root, from) {
            return Err(format!(
                "Something else is at {0} now. Move {0} away first, so that nothing in it gets lost.",
                other.display()
            ));
        }
        let args = ["restore", "--worktree", "--"];
        git(root, &with_paths(&args, &[from]))?;
    }
    if matches!(change.kind, '?' | 'R') {
        return fs::remove_file(root.join(&change.path))
            .map_err(|e| format!("Couldn’t delete {}. {e}", change.path.display()));
    }
    on_paths(root, &["restore", "--worktree"], &now)
}

/// Commits what is staged, if that is still what was on screen.
pub fn commit(
    place: impl Into<Workspace>,
    message: &str,
    reviewed: &Changes,
    stop: &Stop,
) -> Result<(), String> {
    let place = place.into();
    if place != reviewed.workspace {
        return Err("The repository changed. Review the changes again before committing.".into());
    }
    let _alone = place.alone()?;
    if !matches!(place, Workspace::Worktree(_)) {
        refuse_unfinished(place.project())?;
    }
    let root = &place.place()?.root;
    if message.trim().is_empty() {
        return Err("Enter a commit message.".into());
    }
    // Look first, because a hook can change the index.
    let now = status_for(Inspection::new(root, &place), &[])?;
    let conflicts = now.conflicts();
    if !conflicts.is_empty() {
        return Err(format!(
            "Still in conflict: {}. Resolve and stage that first, then commit.",
            name_files(&conflicts)
        ));
    }
    let shown = reviewed.files.iter().filter(|f| f.area == Area::Staged);
    let content = |file: &Change| {
        let (path, from) = (file.path.clone(), file.from.clone());
        (path, from, file.kind, file.seen.clone())
    };
    if now.branch != reviewed.branch {
        return Err(
            "The branch changed after review. Review the changes again before committing.".into(),
        );
    }
    if now.head != reviewed.head || !now.staged().map(content).eq(shown.map(content)) {
        return Err("What is staged changed after it was shown. Review it, then commit.".into());
    }
    let project = place.project();
    let mut starts = Hooks::of(project)?.among(&now.files);
    // Nothing else of a copy's own runs there.
    let copy = matches!(place, Workspace::Worktree(_));
    if copy {
        starts.files.clear();
    }
    if !starts.known(&reviewed.runs) {
        return Err(
            "A file that Git runs by itself changed after it was shown. Review it, then commit."
                .into(),
        );
    }
    let nothing_staged = now.staged().next().is_none();
    let args = ["commit", "-m", message].map(OsStr::new);
    let own = copy.then(|| hooks::folder_of(project)).transpose()?;
    let ended = run_hooked(root, &args, stop, own.as_deref());
    let Err(reason) = ended.and_then(|ended| succeeded(ended, &args)) else {
        return Ok(());
    };
    if nothing_staged {
        return Err("Nothing is staged. Stage a file, then commit.".into());
    }
    if stop.stopped() {
        return match place.place()?.head()? == reviewed.head {
            true => Err("Stopped. Nothing was committed.".into()),
            // Only a hook that runs after the commit was left.
            false => Ok(()),
        };
    }
    Err(reason)
}

/// Publishes a thread copy or explicitly selected repository to its reviewed origin.
pub fn push(
    workspace: impl Into<Workspace>,
    reviewed: &Changes,
    stop: &Stop,
) -> Result<(), String> {
    let workspace = workspace.into();
    if workspace != reviewed.workspace || matches!(workspace, Workspace::Project(_)) {
        return Err("Choose the repository and review its changes before pushing.".into());
    }
    let _alone = workspace.alone()?;
    let place = workspace.place()?;
    let (root, name): (&Path, _) = (&place.root, place.on_branch()?);
    if place.head()? != reviewed.head || Some(name) != reviewed.branch.as_deref() {
        return Err("Thread commits changed. Review the updated diff before pushing.".into());
    }
    let current = changes(&workspace)?;
    if current.origin.is_none() || current.origin != reviewed.origin {
        return Err("The origin remote is missing, changed, or has several push URLs. Check origin before pushing.".into());
    }
    let mut starts = current.runs;
    // Nothing else of a copy's own runs there.
    let own = if let Workspace::Worktree(target) = &workspace {
        starts.files.clear();
        Some(hooks::folder_of(&target.project)?)
    } else {
        None
    };
    if !starts.known(&reviewed.runs) {
        return Err(
            "A file that a hook of this project runs changed after it was shown. Review it, then push."
                .into(),
        );
    }
    let result = run_hooked(
        root,
        &[
            "push",
            "--porcelain",
            "--no-force",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "origin",
            &format!("{}:refs/heads/{name}", reviewed.head),
        ]
        .map(OsStr::new),
        stop,
        own.as_deref(),
    )
    .map_err(|why| match stop.stopped() {
        true => "Stopped. If origin has the commits already, pushing again changes nothing.".into(),
        false => why,
    })?;
    if !result.status.success() {
        return Err(refused_push(&result, name));
    }
    Ok(())
}

/// Why a push failed and what to do about it, with what the remote or a hook said.
fn refused_push(output: &Output, branch: &str) -> String {
    let mut said = lines(&output.stderr);
    // --porcelain writes a refused ref as "!<tab>refs<tab>[rejected] (reason)".
    let stdout = String::from_utf8_lossy(&output.stdout);
    if let Some(status) = stdout.lines().find_map(|line| line.strip_prefix("!\t")) {
        if status.ends_with("(fetch first)") || status.ends_with("(non-fast-forward)") {
            // The name goes into a command, and Git allows shell syntax in it.
            let plain = |b: u8| b.is_ascii_alphanumeric() || b"._/-".contains(&b);
            let word = if branch.bytes().all(plain) {
                branch.to_owned()
            } else {
                format!("'{}'", branch.replace('\'', r"'\''"))
            };
            return format!(
                "Push rejected: origin/{branch} has commits this branch doesn’t.\n\
                 Open this thread’s Terminal, run git pull --rebase origin {word}, then push again."
            );
        }
        let reason = status
            .rsplit_once(" (")
            .and_then(|(_, reason)| reason.strip_suffix(')'))
            .unwrap_or("no reason given");
        said.retain(|line| line.starts_with("remote:"));
        said.extend(lines(
            format!("The remote refused the push: {reason}.").as_bytes(),
        ));
        return tail(&said);
    }
    // No ref was refused. A pre-push hook writes to stdout as well as stderr.
    let mut said = [lines(&output.stdout), said].concat();
    said.retain(|line| !line.starts_with("error: failed to push some refs"));
    let any = |starts: &[&str]| {
        said.iter()
            .any(|line| starts.iter().any(|start| line.starts_with(start)))
    };
    let refused = any(&[
        "fatal: Authentication failed",
        "fatal: could not read Username",
        "fatal: could not read Password",
    ]);
    let unreached = any(&[
        "fatal: Could not read from remote",
        "fatal: unable to access",
    ]);
    if !refused && !unreached {
        // A hook stopped the push.
        return if said.is_empty() {
            "Push to origin failed.".into()
        } else {
            tail(&said)
        };
    }
    let signed_out = refused
        || said.iter().any(|line| {
            line.contains("Permission denied (publickey")
                || line.contains("Host key verification failed")
                || line.ends_with("returned error: 401")
                || line.ends_with("returned error: 403")
        });
    let next = if signed_out {
        "Git couldn’t sign in to origin. Check your credentials, then push again."
    } else {
        "Git couldn’t reach origin. Check its URL, your access and your network, then push again."
    };
    // Git's general advice after a failed connection points at neither problem.
    said.retain(|line| {
        !matches!(
            line.as_str(),
            "" | "fatal: Could not read from remote repository."
                | "Please make sure you have the correct access rights"
                | "and the repository exists."
        )
    });
    said.push(next.into());
    tail(&said)
}
