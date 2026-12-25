use super::{
    Area, Change, Changes, Target,
    command::{LIMIT, error, git, lines, run, run_to, tail, text},
    validate,
    worktree::{ancestor, head},
};
use crate::process::Limit;
use std::{
    ffi::OsStr,
    fs,
    io::ErrorKind,
    os::unix::ffi::OsStrExt,
    path::{Component, Path},
    process::Output,
};

mod preview;
#[cfg(test)]
mod tests;

pub use preview::{Lines, Preview, count, preview};

fn local_files(root: &Path) -> Result<Vec<Change>, String> {
    let status = git(
        root,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ]
        .map(OsStr::new),
    )?;
    let mut working = Vec::new();
    let mut staged = Vec::new();
    for record in status.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let &[x, y, b' ', ref path @ ..] = record else {
            return Err("Invalid Git status record.".into());
        };
        let file = |area, kind: u8| Change {
            path: OsStr::from_bytes(path).into(),
            area,
            kind: char::from(kind),
        };
        match [x, y] {
            [b'?', b'?'] => working.push(file(Area::Working, b'?')),
            [b'U', _] | [_, b'U'] | [b'A', b'A'] | [b'D', b'D'] => {
                working.push(file(Area::Working, b'U'));
            }
            _ => {
                if x != b' ' {
                    staged.push(file(Area::Staged, x));
                }
                if y != b' ' {
                    working.push(file(Area::Working, y));
                }
            }
        }
    }
    working.extend(staged);
    Ok(working)
}

fn committed_files(target: &Target) -> Result<Vec<Change>, String> {
    let records = git(
        &target.root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            "-z",
            "--no-renames",
            "--end-of-options",
            &target.tree.start,
            "HEAD",
            "--",
        ]
        .map(OsStr::new),
    )?;
    let mut fields = records.split(|&b| b == 0).filter(|s| !s.is_empty());
    let mut files = Vec::new();
    while let Some(status) = fields.next() {
        let path = fields.next().ok_or("Missing path in Git diff.")?;
        files.push(Change {
            path: OsStr::from_bytes(path).into(),
            area: Area::Committed,
            kind: char::from(status[0]),
        });
    }
    Ok(files)
}

fn has_origin(root: &Path) -> Result<bool, String> {
    Ok(git(root, &["remote".as_ref()])?
        .split(|&b| b == b'\n')
        .any(|name| name == b"origin"))
}

pub fn changes(target: &Target) -> Result<Changes, String> {
    validate(target)?;
    let revision = head(&target.root)?;
    let mut files = local_files(&target.root)?;
    files.extend(committed_files(target)?);
    let commits = text(
        &target.root,
        &[
            "rev-list",
            "--count",
            "--end-of-options",
            &format!("{}..HEAD", target.tree.start),
            "--",
        ]
        .map(OsStr::new),
    )?
    .parse()
    .map_err(|_| "Invalid Git commit count.")?;
    if head(&target.root)? != revision {
        return Err("The thread branch changed while loading. Refresh changes.".into());
    }
    let merged = commits > 0
        && target.tree.base.as_ref().is_some_and(|base| {
            ancestor(&target.root, &revision, &format!("refs/heads/{base}")).unwrap_or(false)
        });
    Ok(Changes {
        head: revision,
        merged,
        files,
        commits,
        has_origin: has_origin(&target.root)?,
    })
}

// An old selection can now name a directory, symlink or different change.
// Git accepts a directory pathspec as a request to act on all its descendants.
fn check_file(target: &Target, change: &Change) -> Result<(), String> {
    validate(target)?;
    let files = match change.area {
        Area::Committed => committed_files(target)?,
        _ => local_files(&target.root)?,
    };
    if !files.contains(change) {
        return Err("This change is out of date. Refresh changes and try again.".into());
    }
    // A file-to-directory replacement can exist solely in the index.
    if files.iter().any(|other| {
        other.area == change.area
            && other.path != change.path
            && other.path.starts_with(&change.path)
    }) {
        return Err("This path includes other changes. Review them in Git.".into());
    }
    let file = target.root.join(&change.path);
    let mut path = target.root.clone();
    for component in change.path.components() {
        let Component::Normal(name) = component else {
            return Err("Expected a relative Git file path.".into());
        };
        path.push(name);
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_symlink() || (path == file && !meta.is_file()) => {
                return Err("Only regular files are supported.".into());
            }
            Err(e) if e.kind() == ErrorKind::NotFound => break,
            Err(e) => return Err(e.to_string()),
            Ok(_) => {}
        }
    }
    Ok(())
}

/// What `git diff` compares for an area.
fn area(target: &Target, which: Area) -> Vec<&OsStr> {
    match which {
        Area::Working => Vec::new(),
        Area::Staged => vec!["--cached".as_ref()],
        Area::Committed => ["--end-of-options", &target.tree.start, "HEAD"]
            .map(OsStr::new)
            .to_vec(),
    }
}

/// The diff of one file, for [`split`].
fn patch(target: &Target, change: &Change, limit: Limit) -> Result<Vec<u8>, String> {
    check_file(target, change)?;
    let untracked = change.kind == '?';
    let mut args = vec![OsStr::new("diff")];
    if untracked {
        args.push("--no-index".as_ref());
    }
    args.extend(
        [
            "--no-color",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--full-index",
            "--numstat",
            "-z",
            "--patch",
        ]
        .map(OsStr::new),
    );
    args.extend(area(target, change.area));
    args.push("--".as_ref());
    let relative = Path::new(".").join(&change.path);
    if untracked {
        // A file named "-" otherwise means stdin to diff --no-index.
        args.extend(["/dev/null".as_ref(), relative.as_os_str()]);
    } else {
        args.push(change.path.as_os_str());
    }
    let output = run_to(&target.root, &args, limit)?;
    // Git can't write on once enough of it is read.
    let enough = matches!(limit, Limit::Prefix(most) if output.stdout.len() == most);
    if !(enough || output.status.success() || untracked && output.status.code() == Some(1)) {
        return Err(error(&output));
    }
    Ok(output.stdout)
}

/// Whether the file is binary, and the unified patch.
fn split(output: &[u8]) -> Option<(bool, &[u8])> {
    // --numstat -z marks binary files with two dashes. A double NUL
    // separates that machine-readable prefix from the unified patch.
    let separator = output.windows(2).position(|pair| pair == b"\0\0")?;
    Some((output.starts_with(b"-\t-\t"), &output[separator + 2..]))
}

pub fn diff(target: &Target, change: &Change) -> Result<String, String> {
    let output = patch(target, change, Limit::Complete(LIMIT))?;
    let (binary, patch) =
        split(&output).ok_or("No patch is available. Refresh changes and try again.")?;
    if binary || patch.contains(&0) {
        return Err("Binary file. No text preview is available.".into());
    }
    if patch.len() > 256 * 1024 || patch.split_inclusive(|&b| b == b'\n').count() > 4000 {
        return Err("This diff is too large to preview.".into());
    }
    String::from_utf8(patch.to_vec()).map_err(|_| "This diff is not UTF-8 text.".into())
}

pub fn stage(target: &Target, change: &Change) -> Result<(), String> {
    if change.area != Area::Working {
        return Err("Select a working tree change to stage.".into());
    }
    check_file(target, change)?;
    git(
        &target.root,
        &["add".as_ref(), "--".as_ref(), change.path.as_os_str()],
    )?;
    Ok(())
}

pub fn unstage(target: &Target, change: &Change) -> Result<(), String> {
    if change.area != Area::Staged {
        return Err("Select a staged change to unstage.".into());
    }
    check_file(target, change)?;
    git(
        &target.root,
        &[
            "restore".as_ref(),
            "--staged".as_ref(),
            "--".as_ref(),
            change.path.as_os_str(),
        ],
    )?;
    Ok(())
}

pub fn discard(target: &Target, change: &Change, expected_diff: &str) -> Result<(), String> {
    if change.area != Area::Working || !matches!(change.kind, 'M' | 'D') {
        return Err("Only tracked edits or deletions can be discarded.".into());
    }
    if expected_diff.is_empty() || diff(target, change)? != expected_diff {
        return Err("The file changed. Review the new diff before discarding.".into());
    }
    git(
        &target.root,
        &[
            "restore".as_ref(),
            "--worktree".as_ref(),
            "--".as_ref(),
            change.path.as_os_str(),
        ],
    )?;
    Ok(())
}

pub fn commit(target: &Target, message: &str) -> Result<(), String> {
    validate(target)?;
    if message.trim().is_empty() {
        return Err("Enter a commit message.".into());
    }
    // Git says this on stdout, among lines about everything unstaged. Look
    // first, because a hook can change the index.
    let nothing_staged = run(
        &target.root,
        &["diff", "--cached", "--quiet", "--no-ext-diff"].map(OsStr::new),
    )?
    .status
    .success();
    match git(&target.root, &["commit", "-m", message].map(OsStr::new)) {
        Ok(_) => Ok(()),
        Err(_) if nothing_staged => Err("Nothing is staged. Stage a file, then commit.".into()),
        Err(reason) => Err(reason),
    }
}

pub fn push(target: &Target, reviewed: &str) -> Result<(), String> {
    validate(target)?;
    if head(&target.root)? != reviewed {
        return Err("Thread commits changed. Review the updated diff before pushing.".into());
    }
    if !has_origin(&target.root)? {
        return Err("This repository has no origin remote.".into());
    }
    let branch = format!("refs/heads/{}", target.tree.branch);
    let result = run(
        &target.root,
        &[
            "push",
            "--porcelain",
            "--no-force",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "origin",
            &format!("{reviewed}:{branch}"),
        ]
        .map(OsStr::new),
    )?;
    if !result.status.success() {
        return Err(refused_push(&result, &target.tree.branch));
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
