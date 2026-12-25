use super::{
    Area, Change, Changes, Preview, Seen, Stop, Target,
    command::{error, git, git_long, lines, run, run_long, tail, text},
    validate,
    worktree::{ancestor, name_files},
};
use std::{
    collections::HashSet,
    ffi::OsStr,
    fs,
    io::{ErrorKind, Read},
    os::unix::{ffi::OsStrExt, fs::MetadataExt},
    path::{Component, Path, PathBuf},
    process::Output,
    sync::Arc,
};

#[cfg(test)]
mod tests;

const DIFF: [&str; 5] = [
    "--no-ext-diff",
    "--no-textconv",
    "--no-renames",
    "--ignore-submodules=none",
    "--no-color",
];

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

/// Looks at one path if there is one, because looking at all of a large
/// repository takes several times longer.
pub(super) fn status(root: &Path, only: Option<&Path>) -> Result<Status, String> {
    let mut args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--no-renames",
        "--ignore-submodules=none",
        "--untracked-files=all",
        "--",
    ]
    .map(OsStr::new)
    .to_vec();
    args.extend(only.map(Path::as_os_str));
    let output = git(root, &args)?;
    let invalid = || "Invalid Git status record.".to_owned();
    let (mut head, mut branch) = (String::new(), None);
    let (mut conflicts, mut working, mut staged) = (Vec::new(), Vec::new(), Vec::new());
    for record in output.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let words = |count| record.splitn(count, |&b| b == b' ').collect::<Vec<_>>();
        let on_disk = |kind: u8, path: &[u8], module| {
            let path = PathBuf::from(OsStr::from_bytes(path));
            Change {
                seen: on_disk(root, &path, module),
                area: Area::Working,
                kind: char::from(kind),
                path,
            }
        };
        let word = |word: &[u8]| String::from_utf8_lossy(word).into_owned();
        match record[0] {
            b'#' => match words(3)[..] {
                [_, b"branch.oid", oid] if oid != b"(initial)" => head = word(oid),
                [_, b"branch.head", name] if name != b"(detached)" => branch = Some(word(name)),
                _ => {}
            },
            b'?' => working.push(on_disk(b'?', &record[2..], false)),
            // u XY sub m1 m2 m3 mW h1 h2 h3 path
            b'u' => match words(11)[..] {
                [_, _, sub, .., path] => {
                    conflicts.push(on_disk(b'U', path, sub.starts_with(b"S")));
                }
                _ => return Err(invalid()),
            },
            // 1 XY sub mH mI mW hH hI path
            b'1' => match words(9)[..] {
                [_, &[x, y], sub, _, mode, _, _, oid, path] => {
                    if x != b'.' {
                        staged.push(Change {
                            path: OsStr::from_bytes(path).into(),
                            area: Area::Staged,
                            kind: char::from(x),
                            seen: Seen::Index(word(mode), word(oid)),
                        });
                    }
                    if y != b'.' {
                        working.push(on_disk(y, path, sub.starts_with(b"S")));
                    }
                }
                _ => return Err(invalid()),
            },
            _ => return Err(invalid()),
        }
    }
    conflicts.append(&mut working);
    conflicts.append(&mut staged);
    Ok(Status {
        head,
        branch,
        files: conflicts,
    })
}

fn on_disk(root: &Path, path: &Path, module: bool) -> Seen {
    let file = root.join(path);
    match file.symlink_metadata() {
        // Git says why it can't use a file that nobody can read.
        Err(_) => Seen::Missing,
        Ok(meta) if meta.is_dir() && module => {
            Seen::Module(text(&file, &["rev-parse", "HEAD"].map(OsStr::new)).unwrap_or_default())
        }
        Ok(meta) => Seen::File {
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

fn committed_files(root: &Path, from: &str, to: &str) -> Result<Vec<Change>, String> {
    let range = ["--name-status", "-z", "--end-of-options", from, to, "--"];
    let args = [&["diff"], &DIFF[..], &range].concat();
    let records = git(root, &args.iter().map(OsStr::new).collect::<Vec<_>>())?;
    let commits = Arc::new((from.to_owned(), to.to_owned()));
    let mut fields = records.split(|&b| b == 0).filter(|s| !s.is_empty());
    let mut files = Vec::new();
    while let Some(status) = fields.next() {
        let path = fields.next().ok_or("Missing path in Git diff.")?;
        files.push(Change {
            path: OsStr::from_bytes(path).into(),
            area: Area::Committed,
            kind: char::from(status[0]),
            seen: Seen::Commits(commits.clone()),
        });
    }
    Ok(files)
}

const MARKERS: [&str; 2] = ["^<<<<<<< ", "^>>>>>>> "];

/// The files that differ here and hold conflict markers. `diff` says what to
/// compare, and `source` where the newer side is.
fn marked(root: &Path, diff: &[&str], source: &str) -> Result<Vec<PathBuf>, String> {
    let touched = format!("-G{}|{}", MARKERS[0], MARKERS[1]);
    let find = ["--name-only", "-z", &touched];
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

fn has_origin(root: &Path) -> Result<bool, String> {
    Ok(git(root, &["remote".as_ref()])?
        .split(|&b| b == b'\n')
        .any(|name| name == b"origin"))
}

pub fn changes(target: &Target) -> Result<Changes, String> {
    let root = &validate(target)?.root;
    let Status {
        head,
        branch,
        mut files,
    } = status(root, None)?;
    let mut markers = Vec::new();
    if files.iter().any(|file| file.area == Area::Staged) {
        let staged = marked(root, &["--cached"], "")?;
        markers.extend(staged.into_iter().map(|path| (Area::Staged, path)));
    }
    let (mut commits, mut merged) = (0, false);
    // A branch without a commit has none to compare.
    if !head.is_empty() {
        let (from, has_all) = fork(root, target, &head)?;
        if from != head {
            merged = has_all;
            let range = format!("{from}..{head}");
            let count = ["rev-list", "--count", "--end-of-options", &range, "--"];
            commits = text(root, &count.map(OsStr::new))?
                .parse()
                .map_err(|_| "Invalid Git commit count.")?;
            files.extend(committed_files(root, &from, &head)?);
            let committed = marked(root, &[&from, &head], &head)?;
            markers.extend(committed.into_iter().map(|path| (Area::Committed, path)));
        }
    }
    Ok(Changes {
        head,
        branch,
        merged,
        files,
        commits,
        has_origin: has_origin(root)?,
        markers,
    })
}

/// Finds the changes as they are now, and refuses what Git would do more with
/// than the list says. An old selection can now name a directory or a different
/// change, and Git takes a directory to mean everything in it.
fn current(root: &Path, files: &[Change], area: Area) -> Result<Vec<Change>, String> {
    let only = match files {
        [file] => Some(file.path.as_path()),
        _ => None,
    };
    let now = status(root, only)?.files;
    let listed: HashSet<_> = files.iter().map(|file| file.path.as_path()).collect();
    let inside_another = now.iter().find(|other| {
        other.area == area
            && !listed.contains(other.path.as_path())
            && other.path.ancestors().skip(1).any(|p| listed.contains(p))
    });
    if inside_another.is_some() {
        return Err("This path includes other changes. Review them in Git.".into());
    }
    let mut found = std::collections::HashMap::new();
    for change in now.into_iter().filter(|change| change.area == area) {
        found.insert((change.path.clone(), change.kind), change);
    }
    let mut fresh = Vec::new();
    for file in files {
        let now = found
            .remove(&(file.path.clone(), file.kind))
            .filter(|_| file.area == area)
            .ok_or("This change is out of date. Refresh changes and try again.")?;
        if area == Area::Working {
            supported(root, &now)?;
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
            meta.is_file() || meta.is_symlink() || matches!(change.seen, Seen::Module(_))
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
pub fn diff(target: &Target, change: &Change) -> Result<Preview, String> {
    let root = &validate(target)?.root;
    let change = if change.area == Area::Committed {
        // Two commits never change.
        change.clone()
    } else {
        current(root, std::slice::from_ref(change), change.area)?.remove(0)
    };
    Ok(Preview {
        patch: patch(root, &change),
        change,
    })
}

fn patch(root: &Path, change: &Change) -> Result<String, String> {
    let untracked = change.kind == '?';
    let file = root.join(&change.path);
    if untracked && file.is_symlink() {
        // diff --no-index can follow a link out of the checkout.
        let to = fs::read_link(&file).map_err(|e| e.to_string())?;
        let to = to.to_str().ok_or("This link is not UTF-8 text.")?;
        let count = to.lines().count();
        let lines = to.replace('\n', "\n+");
        return Ok(format!(
            "new file mode 120000\n--- /dev/null\n+++ b/{}\n@@ -0,0 +1,{count} @@\n+{lines}\n\\ No newline at end of file\n",
            change.path.display()
        ));
    }
    let mut args = vec!["diff"];
    if untracked {
        args.push("--no-index");
    }
    args.extend(DIFF);
    args.extend(["--full-index", "--numstat", "-z", "--patch"]);
    match &change.seen {
        Seen::Index(..) => args.push("--cached"),
        Seen::Commits(commits) => args.extend(["--end-of-options", &commits.0, &commits.1]),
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
    } else {
        args.push(change.path.as_os_str());
    }
    let output = run(root, &args)?;
    if !(output.status.success() || untracked && output.status.code() == Some(1)) {
        return Err(error(&output));
    }
    // --numstat -z marks binary files with two dashes. A double NUL
    // separates that machine-readable prefix from the unified patch.
    let bytes = output.stdout;
    let separator = bytes
        .windows(2)
        .position(|pair| pair == b"\0\0")
        .ok_or("No patch is available. Refresh changes and try again.")?;
    let (counts, patch) = (&bytes[..separator], &bytes[separator + 2..]);
    let binary = counts.split(|&b| b == 0).any(|r| r.starts_with(b"-\t-\t"));
    if binary || patch.contains(&0) {
        return Err("Binary file. No text preview is available.".into());
    }
    if patch.len() > 256 * 1024 || patch.split_inclusive(|&b| b == b'\n').count() > 4000 {
        return Err("This diff is too large to preview.".into());
    }
    let patch = std::str::from_utf8(patch).map_err(|_| "This diff is not UTF-8 text.")?;
    if change.kind != 'U' {
        return Ok(patch.to_owned());
    }
    // Before the patch comes a line that says the file is in conflict.
    match patch.split_once('\n') {
        Some((_, patch)) if !patch.is_empty() => Ok(patch.to_owned()),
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
            let length = file.path.as_os_str().len() + 1;
            if length > room && args.len() > command.len() + 1 {
                break;
            }
            room = room.saturating_sub(length);
            args.push(file.path.as_os_str());
            rest = others;
        }
        git(root, &args)?;
    }
    Ok(())
}

/// Stages these unstaged changes, if each is still as it was shown.
pub fn stage(target: &Target, files: &[Change]) -> Result<(), String> {
    let root = &validate(target)?.root;
    let now = current(root, files, Area::Working)?;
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
        let module = matches!(file.seen, Seen::Module(_));
        // Something wrote the file in the middle of that.
        if on_disk(root, &file.path, module) != file.seen {
            return Err(format!(
                "{} changed while it was being staged. Review what is staged before you commit.",
                file.path.display()
            ));
        }
        // A submodule stages the commit it is at, and nothing else in it.
        if module
            && status(root, Some(&file.path))?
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
pub fn unstage(target: &Target, files: &[Change]) -> Result<(), String> {
    let root = &validate(target)?.root;
    let now = current(root, files, Area::Staged)?;
    unchanged(files, &now, "unstaging it")?;
    on_paths(root, &["restore", "--staged"], files)
}

/// Throws away an unstaged change for good, if it is still as it was shown. A
/// new file is deleted.
pub fn discard(target: &Target, change: &Change) -> Result<(), String> {
    if change.area != Area::Working || !matches!(change.kind, 'M' | 'D' | 'T' | '?') {
        return Err("Only unstaged edits, deletions and new files can be discarded.".into());
    }
    let root = &validate(target)?.root;
    let change = std::slice::from_ref(change);
    let now = current(root, change, Area::Working)?;
    unchanged(change, &now, "discarding it")?;
    let [change] = change else { unreachable!() };
    if matches!(change.seen, Seen::Module(_)) {
        return Err(format!(
            "{} is a submodule. Discard its changes in that folder.",
            change.path.display()
        ));
    }
    if change.kind == '?' {
        return fs::remove_file(root.join(&change.path))
            .map_err(|e| format!("Couldn’t delete {}. {e}", change.path.display()));
    }
    on_paths(root, &["restore", "--worktree"], &now)
}

/// Commits what is staged, if that is still what was on screen.
pub fn commit(
    target: &Target,
    message: &str,
    reviewed: &Changes,
    stop: &Stop,
) -> Result<(), String> {
    let root = &validate(target)?.root;
    if message.trim().is_empty() {
        return Err("Enter a commit message.".into());
    }
    // Look first, because a hook can change the index.
    let now = status(root, None)?;
    let conflicts = now.conflicts();
    if !conflicts.is_empty() {
        return Err(format!(
            "Still in conflict: {}. Resolve and stage that first, then commit.",
            name_files(&conflicts)
        ));
    }
    let shown = reviewed.files.iter().filter(|f| f.area == Area::Staged);
    if now.head != reviewed.head || !now.staged().eq(shown) {
        return Err("What is staged changed after it was shown. Review it, then commit.".into());
    }
    let nothing_staged = now.staged().next().is_none();
    let args = ["commit", "-m", message].map(OsStr::new);
    let Err(reason) = git_long(root, &args, stop) else {
        return Ok(());
    };
    if nothing_staged {
        return Err("Nothing is staged. Stage a file, then commit.".into());
    }
    if stop.stopped() {
        return match validate(target)?.head()? == reviewed.head {
            true => Err("Stopped. Nothing was committed.".into()),
            // Only a hook that runs after the commit was left.
            false => Ok(()),
        };
    }
    Err(reason)
}

/// Pushes the thread's branch to origin, if it is still what was reviewed.
pub fn push(target: &Target, reviewed: &Changes, stop: &Stop) -> Result<(), String> {
    let place = validate(target)?;
    let (root, name): (&Path, _) = (&place.root, place.on_branch()?);
    if place.head()? != reviewed.head || Some(name) != reviewed.branch.as_deref() {
        return Err("Thread commits changed. Review the updated diff before pushing.".into());
    }
    if !has_origin(root)? {
        return Err("This repository has no origin remote.".into());
    }
    let result = run_long(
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
