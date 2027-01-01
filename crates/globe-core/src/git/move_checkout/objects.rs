//! Git without the user's programs, and what two trees differ in.
use super::{
    DAMAGED, Entry, MAX_CONTENT, MAX_EXPANDED, MAX_GROWTH, MAX_OBJECTS, TOO_LARGE, disk, object_id,
};
use crate::{
    git::{
        command::{self, Store, saved},
        guard,
    },
    process::{Leftovers, Limit, capture_watched},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    ffi::{OsStr, OsString},
    io::{Seek, Write},
    os::unix::ffi::OsStrExt,
    path::Path,
    process::{Output, Stdio},
    time::Duration,
};

const CONFIG: &str = "Globe couldn’t read this project’s Git settings.";
const LFS: &str = "This work has Git LFS files that aren’t in a pushed commit, and a move can’t take them along. Commit and push them first.";
pub(super) const SUBMODULE: &str =
    "This work changes or contains a checked-out submodule, which can’t move with it.";

pub(super) const LINK: &str = "120000";
pub(super) const MODULE: &str = "160000";

/// Runs Git in one checkout. The settings that start a program are off: filters,
/// and the hooks that newer versions of Git take from its settings. `saved` turns
/// off the other hooks, every transport and the file system monitor.
pub(super) struct Git<'a> {
    dir: &'a Path,
    store: Option<&'a Store>,
    settings: Vec<(OsString, &'static str)>,
}

impl<'a> Git<'a> {
    pub fn open(dir: &'a Path) -> Result<Self, String> {
        let find = [
            "config",
            "--null",
            "--name-only",
            "--get-regexp",
            r"^(filter\..*\.(clean|smudge|process|required)|hook\..*\.(command|event|enabled))$",
        ];
        let found = command::run(dir, &find.map(OsStr::new)).map_err(|_| CONFIG)?;
        if !found.status.success() && found.status.code() != Some(1) {
            return Err(CONFIG.into());
        }
        let mut settings = BTreeMap::new();
        for key in found.stdout.split(|b| *b == 0).filter(|k| !k.is_empty()) {
            if settings.len() >= 512 || key.len() > 1024 {
                return Err(CONFIG.into());
            }
            if key.starts_with(b"filter.") {
                let off = if key.ends_with(b".required") {
                    "false"
                } else {
                    ""
                };
                settings.insert(OsStr::from_bytes(key).to_owned(), off);
            } else if let Some(end) = key.iter().rposition(|b| *b == b'.') {
                let mut name = OsStr::from_bytes(&key[..end]).to_owned();
                name.push(".enabled");
                settings.insert(name, "false");
            }
        }
        for event in [
            "post-checkout",
            "post-index-change",
            "reference-transaction",
        ] {
            settings.insert(format!("hook.{event}.enabled").into(), "false");
        }
        Ok(Self {
            dir,
            store: None,
            settings: settings.into_iter().collect(),
        })
    }

    /// The same checkout with Globe's own folder for new objects.
    pub fn over<'b>(&'b self, store: &'b Store) -> Git<'b> {
        Git {
            dir: self.dir,
            store: Some(store),
            settings: self.settings.clone(),
        }
    }

    pub fn run(&self, args: &[&str], input: &[u8], limit: Limit) -> Result<Output, String> {
        const FAILED: &str = "Globe couldn’t run Git for this move.";
        let args: Vec<_> = args.iter().map(OsStr::new).collect();
        let mut cmd = saved(self.dir, &args, self.store);
        for (i, (key, value)) in self.settings.iter().enumerate() {
            cmd.env(format!("GIT_CONFIG_KEY_{i}"), key)
                .env(format!("GIT_CONFIG_VALUE_{i}"), value);
        }
        cmd.env("GIT_CONFIG_COUNT", self.settings.len().to_string())
            .env("GIT_GRAFT_FILE", "/dev/null");
        // The same files give the same commits, so an export can be compared with
        // what was reviewed.
        for who in ["AUTHOR", "COMMITTER"] {
            cmd.env(format!("GIT_{who}_NAME"), "Globe")
                .env(format!("GIT_{who}_EMAIL"), "globe@example.invalid")
                .env(format!("GIT_{who}_DATE"), "@0 +0000");
        }
        let stdin = || -> std::io::Result<Stdio> {
            if input.is_empty() {
                return Ok(Stdio::null());
            }
            // A pipe could fill up while Git waits for its output to be read.
            let mut file = tempfile::tempfile()?;
            file.write_all(input)?;
            file.rewind()?;
            Ok(file.into())
        };
        cmd.stdin(stdin().map_err(|_| FAILED)?)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let left = guard::left().unwrap_or(Duration::from_secs(60));
        let mut greedy = guard::greedy();
        capture_watched(&mut cmd, left, limit, Leftovers::Stop, |pid, _| greedy(pid))
            .map_err(|_| FAILED.into())
    }

    /// What it printed, or `why` if it failed or printed too much.
    pub fn ok(
        &self,
        args: &[&str],
        input: &[u8],
        limit: Limit,
        why: &str,
    ) -> Result<Vec<u8>, String> {
        let output = self.run(args, input, limit).map_err(|_| why)?;
        if !output.status.success() {
            return Err(why.into());
        }
        Ok(output.stdout)
    }

    pub fn text(&self, args: &[&str], why: &str) -> Result<String, String> {
        let output = self.ok(args, &[], Limit::Complete(1 << 20), why)?;
        let text = String::from_utf8(output).map_err(|_| why)?;
        Ok(text.trim_end_matches('\n').to_owned())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Version {
    pub mode: String,
    pub id: String,
}

impl Version {
    /// Nothing if the file isn't there on this side.
    pub fn parse(mode: &str, id: &str) -> Result<Option<Self>, String> {
        match mode {
            "000000" => Ok(None),
            "100644" | "100755" | LINK | MODULE if object_id(id) => Ok(Some(Self {
                mode: mode.into(),
                id: id.into(),
            })),
            _ => Err(DAMAGED.into()),
        }
    }
}

#[derive(Debug)]
pub(super) struct Change {
    pub old: Option<Version>,
    pub new: Option<Version>,
}

pub(super) type Changes = BTreeMap<String, Change>;

fn between(git: &Git, from: &str, to: &str) -> Result<Changes, String> {
    let args = [
        "diff-tree",
        "-r",
        "--raw",
        "-z",
        "--no-renames",
        "--no-abbrev",
        "--ignore-submodules=none",
        from,
        to,
    ];
    let output = git.ok(&args, &[], Limit::Complete(command::LIMIT), TOO_LARGE)?;
    let mut fields = output.split(|b| *b == 0);
    let mut changes = Changes::new();
    while let Some(change) = fields.next().filter(|field| !field.is_empty()) {
        let change = std::str::from_utf8(change).map_err(|_| DAMAGED)?;
        let path = fields.next().ok_or(DAMAGED)?;
        let path = String::from_utf8(path.to_vec()).map_err(|_| disk::BAD_PATH)?;
        let parts: Vec<_> = change.split(' ').collect();
        let [from, to, old, new, _] = parts[..] else {
            return Err(DAMAGED.into());
        };
        let change = Change {
            old: Version::parse(from.strip_prefix(':').ok_or(DAMAGED)?, old)?,
            new: Version::parse(to, new)?,
        };
        changes.insert(path, change);
    }
    Ok(changes)
}

/// The kind and size of each object that is there.
pub(super) fn sizes(
    git: &Git,
    ids: &BTreeSet<String>,
) -> Result<BTreeMap<String, (String, u64)>, String> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let input: String = ids.iter().flat_map(|id| [id.as_str(), "\n"]).collect();
    let limit = Limit::Complete(command::LIMIT);
    let output = git.ok(
        &["cat-file", "--batch-check"],
        input.as_bytes(),
        limit,
        DAMAGED,
    )?;
    let output = String::from_utf8(output).map_err(|_| DAMAGED)?;
    Ok(output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(' ');
            let (id, kind, size) = (fields.next()?, fields.next()?, fields.next()?);
            Some((id.to_owned(), (kind.to_owned(), size.parse().ok()?)))
        })
        .collect())
}

pub(super) fn contents(
    git: &Git,
    ids: &BTreeSet<String>,
) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let sizes = sizes(git, ids)?;
    let mut total = 0u64;
    for id in ids {
        match sizes.get(id) {
            Some((kind, size)) if kind == "blob" => total += *size,
            _ => return Err(DAMAGED.into()),
        }
    }
    if total > MAX_CONTENT {
        return Err(TOO_LARGE.into());
    }
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let input: String = ids.iter().flat_map(|id| [id.as_str(), "\n"]).collect();
    // Each comes after a line with its name, kind and size.
    let limit = Limit::Complete(total as usize + ids.len() * 128);
    let output = git.ok(&["cat-file", "--batch"], input.as_bytes(), limit, DAMAGED)?;
    let mut rest = &output[..];
    let mut found = BTreeMap::new();
    for id in ids {
        let size = sizes[id].1 as usize;
        let header = format!("{id} blob {size}\n");
        let body = rest.strip_prefix(header.as_bytes()).ok_or(DAMAGED)?;
        let (bytes, after) = body.split_at_checked(size).ok_or(DAMAGED)?;
        rest = after.strip_prefix(b"\n").ok_or(DAMAGED)?;
        found.insert(id.clone(), bytes.to_vec());
    }
    Ok(found)
}

/// Limits what the pack holds without compression, and refuses a file whose content
/// Git LFS has somewhere else. This also fails if any object is missing.
pub(super) fn weigh(git: &Git, snapshot: &str, requires: &[String]) -> Result<(), String> {
    let mut list = vec![
        "rev-list",
        "--objects",
        "--no-object-names",
        snapshot,
        "--not",
    ];
    list.extend(requires.iter().map(String::as_str));
    let list = git.ok(&list, &[], Limit::Complete(MAX_OBJECTS * 65), TOO_LARGE)?;
    let list = String::from_utf8(list).map_err(|_| DAMAGED)?;
    let ids: BTreeSet<_> = list.lines().map(str::to_owned).collect();
    let sizes = sizes(git, &ids)?;
    if sizes.len() != ids.len() {
        return Err(DAMAGED.into());
    }
    let total: u64 = sizes.values().map(|(_, size)| size).sum();
    if ids.len() > MAX_OBJECTS || total > MAX_EXPANDED {
        return Err(TOO_LARGE.into());
    }
    // The specification keeps a pointer below this size.
    let small = sizes
        .into_iter()
        .filter(|(_, (kind, size))| kind == "blob" && *size < 1024)
        .map(|(id, _)| id)
        .collect();
    let pointer = |bytes: &Vec<u8>| bytes.starts_with(b"version https://git-lfs.github.com/spec/");
    if contents(git, &small)?.values().any(pointer) {
        return Err(LFS.into());
    }
    Ok(())
}

/// Limits what the checkout has beyond the shared commit.
pub(super) fn growth(git: &Git, base: &str, index: &str) -> Result<(), String> {
    let changes = between(git, base, index)?;
    let new = || {
        let new = changes.values().filter_map(|change| change.new.as_ref());
        new.filter(|version| version.mode != MODULE)
    };
    let sizes = sizes(git, &new().map(|version| version.id.clone()).collect())?;
    let mut total = 0u64;
    for version in new() {
        let (_, size) = sizes.get(&version.id).ok_or(DAMAGED)?;
        total = total.saturating_add(*size);
    }
    if total > MAX_GROWTH {
        return Err(TOO_LARGE.into());
    }
    Ok(())
}

/// The uncommitted part, read back from Globe's two commits. The sender and the
/// receiver both get the list of files from here, so it can't claim anything else.
pub(super) struct Moved {
    /// From the last commit to the index.
    pub staged: Changes,
    /// From the index to the files.
    pub work: Changes,
    /// Each new version in those two.
    pub contents: BTreeMap<String, Vec<u8>>,
    pub files: Vec<Entry>,
}

impl Moved {
    pub fn read(git: &Git, head: &str, index: &str, snapshot: &str) -> Result<Self, String> {
        let staged = between(git, head, index)?;
        let work = between(git, index, snapshot)?;
        let all = || staged.iter().chain(&work);
        for (path, change) in all() {
            disk::check_path(path)?;
            let versions = [&change.old, &change.new];
            if versions.into_iter().flatten().any(|v| v.mode == MODULE) {
                return Err(SUBMODULE.into());
            }
        }
        let new = all().filter_map(|(path, change)| Some((path, change.new.as_ref()?)));
        let contents = contents(git, &new.clone().map(|(_, v)| v.id.clone()).collect())?;
        for (path, version) in new {
            if version.mode == LINK {
                disk::check_link(path, &contents[&version.id])?;
            }
        }
        let paths: BTreeSet<_> = all().map(|(path, _)| path).collect();
        let files = paths
            .into_iter()
            .map(|path| {
                let (stage, edit) = (staged.get(path), work.get(path));
                let now = edit.or(stage).and_then(|change| change.new.as_ref());
                let bytes = now.map_or(&[][..], |version| contents[&version.id].as_slice());
                Entry {
                    path: path.clone(),
                    staged: stage.is_some(),
                    unstaged: edit.is_some_and(|change| change.old.is_some()),
                    untracked: edit.is_some_and(|change| change.old.is_none()),
                    binary: bytes.iter().take(8000).any(|byte| *byte == 0),
                    bytes: bytes.len(),
                }
            })
            .collect();
        Ok(Self {
            staged,
            work,
            contents,
            files,
        })
    }
}
