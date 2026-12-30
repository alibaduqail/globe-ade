//! Capture reviewed edits for a conversation copy without updating the index.
use super::{
    CheckoutIdentity, Disk, Workspace, checkout_identity, checkout_root, command,
    repositories::without_filters, worktree::Place,
};
use crate::{
    portable::shareable_text,
    process::{self, Leftovers, Limit},
    runtime::repositories::Approval,
    workspace_files::{MAX_TEXT, open_physical_root, open_relative},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::OsStr,
    io::Read,
    os::unix::fs::MetadataExt,
    path::Path,
    process::Stdio,
    sync::Arc,
    time::Duration,
};

#[cfg(test)]
mod tests;

const LIMIT: usize = 48 * 1024;
const INVALID: &str = "Choose 1 to 12 distinct, relative file paths in the thread’s checkout.";
const UNSAFE: &str =
    "Choose tracked text edits or fully staged new text files without links or conflicts.";
const CHANGED: &str = "The checkout or selected files changed. Review the edits again.";
const FAILED: &str = "Git could not capture the complete selection within 48 KiB.";

#[derive(Clone, PartialEq, Eq)]
pub struct Patch {
    pub base: String,
    pub diff: String,
    source: Arc<Source>,
    approval: Option<Arc<Approval>>,
}

#[derive(PartialEq, Eq)]
struct Source {
    checkout: CheckoutIdentity,
    folder: (u64, u64),
}

fn private_component(part: &str) -> bool {
    #[rustfmt::skip]
    const STEMS: &[&str] = &[
        "private", "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519",
        "service-account", "service_account", "serviceaccountkey",
    ];
    #[rustfmt::skip]
    const EXTENSIONS: &[&str] = &[
        "env", "key", "pem", "p8", "p12", "pfx", "ppk", "jks", "keystore", "kdbx",
        "tfstate", "tfvars", "age", "asc", "enc", "encrypted", "gpg", "pgp", "sops",
    ];
    let mut parts = part.split('.');
    part.starts_with('.')
        || parts.next().is_some_and(|stem| STEMS.contains(&stem))
        || parts.any(|ext| EXTENSIONS.contains(&ext))
}

fn selection(modified: &[String], added: &[String]) -> Result<Vec<String>, String> {
    if !(1..=12).contains(&(modified.len() + added.len())) {
        return Err(INVALID.into());
    }
    let mut seen = BTreeSet::new();
    for name in modified.iter().chain(added) {
        let new = added.contains(name);
        if name.len() > 256
            || new && !shareable_text(name)
            || name.split('/').any(|part| {
                let lower = part.to_ascii_lowercase();
                part.is_empty()
                    || part.trim() != part
                    || part.ends_with('.')
                    || part.starts_with('-')
                    || new && private_component(&lower)
                    || matches!(
                        lower.as_str(),
                        ".git" | ".ssh" | ".netrc" | ".npmrc" | ".pgpass"
                    )
                    || lower.starts_with(".env")
                    || [".env", ".pem", ".key"]
                        .iter()
                        .any(|suffix| lower.ends_with(suffix))
                    || !part
                        .chars()
                        .all(|c| c.is_alphanumeric() || "-_. +@".contains(c))
            })
            || !seen.insert(name.to_ascii_lowercase())
        {
            return Err(INVALID.into());
        }
    }
    Ok([modified, added].concat())
}

fn source(workspace: &Workspace) -> Result<(Place, Source), String> {
    let folder = workspace.path();
    if !folder.is_absolute() || folder.is_symlink() {
        return Err(INVALID.into());
    }
    let place = workspace.place().map_err(|_| UNSAFE)?;
    let marker = place
        .root
        .join(".git")
        .symlink_metadata()
        .map_err(|_| UNSAFE)?;
    if !(marker.is_dir() || marker.is_file() && matches!(workspace, Workspace::Worktree(_)))
        || folder.canonicalize().as_ref().ok() != Some(&place.cwd)
        || checkout_root(&place.cwd) != Some(&place.root)
    {
        return Err(UNSAFE.into());
    }
    let root = open_physical_root(&place.root)
        .and_then(|f| f.metadata())
        .map_err(|_| UNSAFE)?;
    let checkout = checkout_identity(&place.cwd)
        .map_err(|_| UNSAFE)?
        .ok_or(UNSAFE)?;
    Ok((
        place,
        Source {
            checkout,
            folder: (root.dev(), root.ino()),
        },
    ))
}

fn git(folder: &Path, args: &[&str], paths: &[String]) -> Result<String, String> {
    let args: Vec<_> = args.iter().map(OsStr::new).collect();
    let mut cmd = command::saved(folder, &args, None);
    without_filters(folder, &mut cmd).map_err(|_| FAILED)?;
    if !paths.is_empty() {
        cmd.arg("--").args(paths);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = process::capture(
        &mut cmd,
        Duration::from_secs(10),
        Limit::Complete(LIMIT),
        Leftovers::Stop,
        |_| false,
    )
    .map_err(|_| FAILED)?;
    if !output.status.success() || !output.stderr.is_empty() {
        return Err(FAILED.into());
    }
    String::from_utf8(output.stdout).map_err(|_| UNSAFE.into())
}

struct Addition {
    executable: bool,
    text: String,
}

fn files(
    place: &Place,
    paths: &[String],
    additions: &BTreeMap<String, Addition>,
) -> Result<Vec<Disk>, String> {
    let root = open_physical_root(&place.cwd).map_err(|_| UNSAFE)?;
    let mut files = Vec::new();
    for path in paths {
        let file = open_relative(&root, Path::new(path)).map_err(|_| UNSAFE)?;
        let info = file.metadata().map_err(|_| UNSAFE)?;
        let full = place.cwd.join(path);
        let added = additions.get(path);
        if info.nlink() != 1
            || info.len() > MAX_TEXT as u64
            || added.is_some_and(|entry| {
                info.mode() & 0o044 == 0
                    || entry.executable != (info.mode() & 0o100 != 0)
                    || entry.text.len() as u64 != info.len()
            })
            || checkout_root(full.parent().ok_or(UNSAFE)?) != Some(&place.root)
        {
            return Err(UNSAFE.into());
        }
        let mut text = String::new();
        file.take(info.len() + 1)
            .read_to_string(&mut text)
            .map_err(|_| UNSAFE)?;
        if text.len() as u64 != info.len()
            || text.contains('\0')
            || added.is_some_and(|entry| entry.text != text)
            || text
                .lines()
                .any(|line| line.starts_with("<<<<<<< ") || line.starts_with(">>>>>>> "))
        {
            return Err(UNSAFE.into());
        }
        files.push(Disk::File {
            size: info.len(),
            inode: info.ino(),
            mode: info.mode(),
            written: (info.mtime(), info.mtime_nsec()),
            changed: (info.ctime(), info.ctime_nsec()),
        });
    }
    Ok(files)
}

fn oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn check_additions(place: &Place, added: &[String]) -> Result<(), String> {
    let ignored = [
        "ls-files",
        "--cached",
        "--ignored",
        "--exclude-standard",
        "-z",
    ];
    if !git(&place.cwd, &ignored, added)?.is_empty() {
        return Err(UNSAFE.into());
    }
    // The index can still assign an encryption filter after an unstaged
    // edit to .gitattributes. Inspect both copies without running drivers.
    for cached in [false, true] {
        let mut args = vec!["check-attr", "-z"];
        if cached {
            args.push("--cached");
        }
        let keys = ["filter", "diff", "working-tree-encoding"];
        args.extend(keys);
        let attributes = git(&place.cwd, &args, added)?;
        let fields: Vec<_> = attributes.split_terminator('\0').collect();
        if fields.len() != added.len() * keys.len() * 3 {
            return Err(UNSAFE.into());
        }
        for [_, key, value] in fields.as_chunks::<3>().0 {
            let safe = match *key {
                "filter" | "working-tree-encoding" => matches!(*value, "unspecified" | "unset"),
                "diff" => *value != "unset" && !value.to_ascii_lowercase().contains("crypt"),
                _ => false,
            };
            if !safe {
                return Err(UNSAFE.into());
            }
        }
    }
    Ok(())
}

fn index(place: &Place, paths: &[String], added: &[String]) -> Result<String, String> {
    if !git(&place.root, &["ls-files", "--unmerged", "-z"], &[])?.is_empty() {
        return Err(UNSAFE.into());
    }
    if !added.is_empty() {
        check_additions(place, added)?;
    }
    git(&place.cwd, &["ls-files", "--stage", "-v", "-z"], paths)
}

fn plain_text(text: &str) -> bool {
    shareable_text(text)
        && !text.contains("ENC[")
        && !text.lines().any(|line| {
            let line = line.trim_start();
            [
                "$ANSIBLE_VAULT;",
                "age-encryption.org/v1",
                "U2FsdGVkX1",
                "Salted__",
                "version https://git-lfs.github.com/spec/",
                "<<<<<<<",
                ">>>>>>>",
            ]
            .iter()
            .any(|prefix| line.starts_with(prefix))
        })
}

fn tracked(
    place: &Place,
    base: &str,
    paths: &[String],
    modified: &[String],
    index: &str,
) -> Result<BTreeMap<String, Addition>, String> {
    let tree = git(&place.cwd, &["ls-tree", "-l", "-z", base], paths)?;
    let mut additions = BTreeMap::new();
    let mut remaining = LIMIT;
    for (listing, staged) in [(tree.as_str(), false), (index, true)] {
        if !listing.is_empty() && !listing.ends_with('\0') {
            return Err(UNSAFE.into());
        }
        let expected = if staged { paths } else { modified };
        let mut left: BTreeSet<_> = expected.iter().map(String::as_str).collect();
        for record in listing.split_terminator('\0') {
            let (fields, name) = record.split_once('\t').ok_or(UNSAFE)?;
            let fields: Vec<_> = fields.split_ascii_whitespace().collect();
            if !left.remove(name) {
                return Err(UNSAFE.into());
            }
            let (mode, id) = match fields.as_slice() {
                ["100644" | "100755", "blob", id, size]
                    if !staged && oid(id) && size.parse::<usize>().is_ok_and(|n| n <= MAX_TEXT) =>
                {
                    continue;
                }
                ["H", mode @ ("100644" | "100755"), id, "0"] if staged && oid(id) => (*mode, *id),
                _ => return Err(UNSAFE.into()),
            };
            if modified.iter().any(|path| path == name) {
                continue;
            }
            // Intent-to-add has no staged text. Compare raw bytes, even
            // when Git would normalize line endings or trust its stat cache.
            let text = git(&place.cwd, &["cat-file", "blob", id], &[])?;
            remaining = remaining.checked_sub(text.len()).ok_or(FAILED)?;
            if !plain_text(&text) {
                return Err(UNSAFE.into());
            }
            additions.insert(
                name.to_owned(),
                Addition {
                    executable: mode == "100755",
                    text,
                },
            );
        }
        if !left.is_empty() {
            return Err(UNSAFE.into());
        }
    }
    Ok(additions)
}

// Git may omit an unchanged file, including one whose staged edit was undone
// on disk. Require a text hunk for each exact path in this same diff.
fn complete(diff: &str, modified: &[String], added: &[String]) -> bool {
    let mut left = BTreeMap::new();
    for path in modified.iter().chain(added) {
        left.insert(format!("a/{path} b/{path}"), added.contains(path));
    }
    let Some(diff) = diff.strip_prefix("diff --git ") else {
        return false;
    };
    for file in diff.split("\ndiff --git ") {
        let Some((header, body)) = file.split_once('\n') else {
            return false;
        };
        if left.remove(header) != Some(body.starts_with("new file mode "))
            || !body.lines().any(|line| line.starts_with("@@ -"))
        {
            return false;
        }
    }
    left.is_empty()
}

pub fn capture(workspace: &Workspace, paths: &[String]) -> Result<Patch, String> {
    capture_with_additions(workspace, paths, &[])
}

pub fn capture_with_additions(
    workspace: &Workspace,
    modified: &[String],
    added: &[String],
) -> Result<Patch, String> {
    if matches!(workspace, Workspace::Repository(_)) {
        return Err(INVALID.into());
    }
    capture_selected(workspace, modified, added)
}

pub fn capture_repository(
    store: &Path,
    project: &Path,
    path: &Path,
    modified: &[String],
    added: &[String],
) -> Result<Patch, String> {
    let approval = Approval::for_transfer(store, project, path)
        .ok_or("Choose a separate tracked repository with current local agent access.")?;
    let patch = capture_selected(&approval.pinned_workspace(), modified, added)?;
    if Approval::for_transfer(store, project, path).as_ref() != Some(&approval) {
        return Err(CHANGED.into());
    }
    Ok(Patch {
        approval: Some(Arc::new(approval)),
        ..patch
    })
}

fn capture_selected(
    workspace: &Workspace,
    modified: &[String],
    added: &[String],
) -> Result<Patch, String> {
    let paths = selection(modified, added)?;
    let (place, source_before) = source(workspace)?;
    let base = place.head()?;
    if !oid(&base) {
        return Err(UNSAFE.into());
    }
    let staged = index(&place, &paths, added)?;
    let additions = tracked(&place, &base, &paths, modified, &staged)?;
    let before = files(&place, &paths, &additions)?;
    let diff = git(
        &place.cwd,
        &[
            "-c",
            "diff.autoRefreshIndex=false",
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--diff-filter=AM",
            "--no-color",
            "--ignore-submodules=all",
            "--relative",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--abbrev=12",
            "--unified=3",
            &base,
        ],
        &paths,
    )?;
    if !complete(&diff, modified, added) {
        return Err(UNSAFE.into());
    }
    if !shareable_text(&diff) {
        return Err("The selected edits contain private or unsafe text.".into());
    }
    if !added.is_empty() && staged != index(&place, &paths, added)? {
        return Err(CHANGED.into());
    }
    let (after, source_after) = source(workspace)?;
    if source_before != source_after
        || after.head()? != base
        || after.branch != place.branch
        || before != files(&after, &paths, &additions)?
    {
        return Err(CHANGED.into());
    }
    Ok(Patch {
        base,
        diff,
        source: Arc::new(source_before),
        approval: None,
    })
}
