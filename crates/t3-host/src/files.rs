//! Access the selected project's current, tracked files. A client names a
//! published workspace but never supplies the path used to open its root.
mod contents;
mod edits;
mod entries;
mod metadata;
pub(crate) use edits::Edits;
use entries::Entries;
#[cfg(test)]
mod tests;

use crate::{Fault, projection};
use globe_core::{
    git::{self, Stop, Tracked, Workspace},
    workspace_files::{open_physical_root, open_relative},
};
use globe_engine::engine::{Engine, Space, ThreadHandle};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    fs::{File, Metadata},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

const MAX_BYTES: u64 = 512 * 1024;

#[derive(Clone, Copy)]
pub(crate) enum Method {
    Read,
    Search,
    Contents,
    List,
    Metadata,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ReadFile {
    cwd: String,
    relative_path: String,
}

enum Request {
    Read(PathBuf),
    Entries(Entries),
    Contents(contents::Search),
    Metadata(Vec<PathBuf>),
}

fn relative(path: &str) -> bool {
    path.encode_utf16().count() <= 4096
        && !path.contains('\\')
        && !path.chars().any(char::is_control)
        && path.as_bytes().get(1) != Some(&b':')
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !part.eq_ignore_ascii_case(".git"))
}

fn active(stop: &Stop) -> Result<(), Fault> {
    if stop.stopped() {
        Err(Fault::Unavailable)
    } else {
        Ok(())
    }
}

fn worktree(handle: &ThreadHandle, space: &Space, cwd: &str) -> Option<Workspace> {
    handle.read_open(|thread| {
        let workspace = Workspace::Worktree(thread.target()?);
        (workspace.path().to_str() == Some(cwd) && projection::visible(thread, space))
            .then_some(workspace)
    })?
}

pub(crate) fn select(
    engine: &Engine,
    space: &Space,
    cwd: &str,
    stop: &Stop,
) -> Result<(Workspace, Option<ThreadHandle>), Fault> {
    active(stop)?;
    if !engine.spaces().contains(space) {
        return Err(Fault::Denied);
    }
    if space.root.to_str() == Some(cwd) {
        return Ok((Workspace::Project(space.root.clone()), None));
    }
    for handle in engine.project_threads(space) {
        active(stop)?;
        if let Some(workspace) = worktree(&handle, space, cwd) {
            return Ok((workspace, Some(handle)));
        }
    }
    Err(Fault::Denied)
}

struct Checkout {
    folder: PathBuf,
    directory: File,
    identity: git::CheckoutIdentity,
}

impl Checkout {
    fn open(workspace: &Workspace, stop: &Stop) -> Result<Self, Fault> {
        active(stop)?;
        let folder = workspace
            .check()
            .map_err(|_| Fault::Unavailable)?
            .into_path();
        if !folder.is_absolute() || folder.iter().any(|part| part.eq_ignore_ascii_case(".git")) {
            return Err(Fault::Denied);
        }
        // The shell publishes the original worktree spelling, including
        // aliases such as /var. Git returns the physical path. Its fallback
        // to the checkout root for a missing project subfolder is too broad.
        if let Workspace::Worktree(target) = workspace {
            let root = target.root.canonicalize().map_err(|_| Fault::Stale)?;
            if root.join(&target.tree.subdir) != folder {
                return Err(Fault::Stale);
            }
        }
        let directory = open_physical_root(&folder).map_err(|_| Fault::Unavailable)?;
        active(stop)?;
        let identity = git::checkout_identity(&folder)
            .map_err(|_| Fault::Unavailable)?
            .ok_or(Fault::Unavailable)?;
        // Git looked up the checkout by name. Verify the named directory
        // once more after Git exits, while we still hold the first one.
        let current = open_physical_root(&folder)
            .and_then(|dir| dir.metadata())
            .map_err(|_| Fault::Stale)?;
        if !same(&directory.metadata().map_err(|_| Fault::Stale)?, &current) {
            return Err(Fault::Stale);
        }
        Ok(Self {
            folder,
            directory,
            identity,
        })
    }

    fn verify(&self, workspace: &Workspace, stop: &Stop) -> Result<(), Fault> {
        let current = Self::open(workspace, stop)?;
        let before = self.directory.metadata().map_err(|_| Fault::Stale)?;
        let after = current.directory.metadata().map_err(|_| Fault::Stale)?;
        if self.folder != current.folder
            || self.identity != current.identity
            || !same(&before, &after)
        {
            return Err(Fault::Stale);
        }
        Ok(())
    }

    fn index(&self, within: &[PathBuf], stop: &Stop) -> Result<Tracked, Fault> {
        active(stop)?;
        git::tracked(&self.folder, within).map_err(|_| Fault::Unavailable)
    }

    fn regular(&self, path: &Path) -> Result<(File, Metadata), Fault> {
        let file = open_relative(&self.directory, path).map_err(|_| Fault::Missing)?;
        let info = file.metadata().map_err(|_| Fault::Missing)?;
        if info.nlink() != 1 {
            return Err(Fault::Missing);
        }
        Ok((file, info))
    }
    fn verify_file(&self, path: &Path, before: &Metadata) -> Result<(), Fault> {
        // Keep the original descriptor alive across the second walk,
        // so an unlinked file cannot donate its inode to a replacement.
        let (_, after) = self.regular(path).map_err(|_| Fault::Stale)?;
        if !same(before, &after)
            || before.len() != after.len()
            || (before.ctime(), before.ctime_nsec()) != (after.ctime(), after.ctime_nsec())
            || (before.mtime(), before.mtime_nsec()) != (after.mtime(), after.mtime_nsec())
        {
            return Err(Fault::Stale);
        }
        Ok(())
    }
}

fn same(left: &Metadata, right: &Metadata) -> bool {
    (left.dev(), left.ino()) == (right.dev(), right.ino())
}

fn text(file: &File, size: u64) -> Result<String, Fault> {
    let mut bytes = Vec::new();
    file.take(MAX_BYTES)
        .read_to_end(&mut bytes)
        .map_err(|_| Fault::Unavailable)?;
    if bytes.len() as u64 != size.min(MAX_BYTES) {
        return Err(Fault::Stale);
    }
    if bytes.contains(&0) {
        return Err(Fault::Unsupported);
    }
    if let Err(error) = std::str::from_utf8(&bytes) {
        if size <= MAX_BYTES || error.error_len().is_some() {
            return Err(Fault::Unsupported);
        }
        // A preview can end inside one UTF-8 character.
        bytes.truncate(error.valid_up_to());
    }
    String::from_utf8(bytes).map_err(|_| Fault::Unsupported)
}

pub(crate) fn query(
    engine: &Engine,
    space: &Space,
    payload: Value,
    method: Method,
    edits: Option<&Edits>,
    stop: &Stop,
) -> Result<Value, Fault> {
    if !payload.is_object() {
        return Err(Fault::Invalid);
    }
    let (cwd, request) = match method {
        Method::Read => {
            let input: ReadFile = serde_json::from_value(payload).map_err(|_| Fault::Invalid)?;
            if !relative(&input.relative_path) {
                return Err(Fault::Invalid);
            }
            (input.cwd, Request::Read(input.relative_path.into()))
        }
        Method::Contents => {
            let (cwd, search) = contents::Search::parse(payload)?;
            (cwd, Request::Contents(search))
        }
        Method::Metadata => return metadata::batch(engine, space, payload, stop),
        Method::List | Method::Search => {
            let (cwd, entries) = if matches!(method, Method::List) {
                Entries::list(payload)?
            } else {
                Entries::search(payload)?
            };
            (cwd, Request::Entries(entries))
        }
    };
    read(engine, space, &cwd, request, edits, stop)
}

fn read(
    engine: &Engine,
    space: &Space,
    cwd: &str,
    request: Request,
    edits: Option<&Edits>,
    stop: &Stop,
) -> Result<Value, Fault> {
    let (workspace, owner) = select(engine, space, cwd, stop)?;
    let checkout = Checkout::open(&workspace, stop)?;
    let within = match &request {
        Request::Read(path) => std::slice::from_ref(path),
        Request::Entries(entries) => entries.within(),
        Request::Metadata(paths)
            if paths.iter().all(|path| !path.as_os_str().is_empty())
                && paths.iter().map(|p| p.as_os_str().len()).sum::<usize>() <= 32 * 1024 =>
        {
            paths.as_slice()
        }
        Request::Contents(_) | Request::Metadata(_) => &[],
    };
    let tracked = checkout.index(within, stop)?;
    let verify = || {
        if checkout.index(within, stop)? != tracked {
            return Err(Fault::Stale);
        }
        checkout.verify(&workspace, stop)
    };
    active(stop)?;
    let response = match &request {
        Request::Read(path) => {
            if !tracked.files.contains(path)
                || tracked.links.contains(path)
                || tracked.repositories.contains(path)
            {
                return Err(Fault::Missing);
            }
            let (file, before) = checkout.regular(path)?;
            let contents = text(&file, before.len())?;
            let writable = edits.is_some() && before.len() <= MAX_BYTES;
            let snapshot = writable
                .then(|| {
                    globe_core::workspace_files::edit::read(&workspace, &checkout.folder, path).ok()
                })
                .flatten()
                .filter(|snapshot| snapshot.raw() == contents);
            verify()?;
            checkout.verify_file(path, &before)?;
            let read_only = snapshot.is_none();
            if let Some(edits) = edits {
                edits.remember(cwd, path, snapshot);
            }
            json!({"relativePath":path,"contents":contents,"byteLength":before.len(),
                   "truncated":before.len()>MAX_BYTES,"readOnly":read_only})
        }
        Request::Contents(search) => {
            let results = search.collect(&checkout, &tracked, stop)?;
            verify()?;
            results
        }
        Request::Entries(entries) => {
            let results = entries.collect(&checkout, &tracked, stop)?;
            verify()?;
            results
        }
        Request::Metadata(paths) => {
            let results = metadata::collect(&checkout, &tracked, paths, stop)?;
            verify()?;
            results
        }
    };
    active(stop)?;
    if !engine.spaces().contains(space)
        || owner.is_some_and(|handle| worktree(&handle, space, cwd).as_ref() != Some(&workspace))
    {
        return Err(Fault::Stale);
    }
    Ok(response)
}
