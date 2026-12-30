//! The prepared profile is also the rollback marker. Moving it out of the
//! staging directory commits both versions of the project's thread history.
use crate::{engine::space_id, history::Record};
use rustix::{
    fs::{
        AtFlags, Dir, FileType, Mode, OFlags, RenameFlags, fstat, fsync, mkdirat, open, openat,
        renameat, renameat_with, statat, unlinkat,
    },
    io::Errno,
};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
    sync::{Arc, PoisonError, RwLock},
};
use tempfile::NamedTempFile;
use uuid::Uuid;

const STAGING: &str = ".deleting-project-";
const DELETED: &str = ".deleted-threads-";
const PROFILE: &str = "spaces.json";
const IDS: &str = "ids.json";
const VERSIONS: [&str; 2] = ["v1", "v2"];

pub(super) struct Request {
    pub project: PathBuf,
    pub ids: Vec<String>,
    pub profile: NamedTempFile,
}

#[derive(Clone, Default)]
pub(super) struct Deleted {
    ids: Arc<RwLock<HashMap<String, HashSet<String>>>>,
    blocked: HashSet<String>,
}

fn valid(id: &str) -> bool {
    Uuid::try_parse(id).is_ok_and(|uuid| uuid.to_string() == id)
}

fn directory() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW
}

fn child(dir: &File, name: impl rustix::path::Arg) -> io::Result<File> {
    Ok(openat(dir, name, directory(), Mode::empty())?.into())
}

fn present(dir: &File, name: &str) -> io::Result<bool> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(_) => Ok(true),
        Err(Errno::NOENT) => Ok(false),
        Err(error) => Err(error.into()),
    }
}

impl Deleted {
    pub(super) fn recover(root: &Path) -> Self {
        let mut deleted = Self::default();
        let Ok(entries) = fs::read_dir(root) else {
            return deleted;
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(key) = name
                .to_str()
                .and_then(|s| s.strip_prefix(STAGING).or_else(|| s.strip_prefix(DELETED)))
                .filter(|key| valid(key))
            else {
                continue;
            };
            match recover(root, key) {
                Ok(ids) => deleted.remember(key, ids),
                Err(error) => {
                    eprintln!("Couldn’t recover project {key}: {error}");
                    deleted.blocked.insert(key.to_owned());
                }
            }
        }
        deleted
    }

    pub(super) fn ready(&self) -> bool {
        self.blocked.is_empty()
    }

    pub(super) fn blocked(&self, project: &Path) -> bool {
        !self.ready() && self.blocked.contains(&space_id(project))
    }

    pub(super) fn contains(&self, project: &Path, id: &str) -> bool {
        let retired = self.ids.read().unwrap_or_else(PoisonError::into_inner);
        !retired.is_empty()
            && retired
                .get(&space_id(project))
                .is_some_and(|ids| ids.contains(id))
    }

    fn remember(&self, key: &str, ids: HashSet<String>) {
        if !ids.is_empty() {
            self.ids
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(key.to_owned(), ids);
        }
    }

    pub(super) fn refuses(&self, record: &Record) -> bool {
        self.contains(&record.project, &record.id) || self.blocked(&record.project)
    }

    pub(super) fn commit(&mut self, root: &Path, request: Request) -> io::Result<()> {
        let Request {
            project,
            ids,
            mut profile,
        } = request;
        if !ids.iter().all(|id| valid(id)) || profile.path().parent() != Some(root) {
            return Err(ErrorKind::InvalidInput.into());
        }
        let key = space_id(&project);
        if self.blocked(&project) {
            return Err(io::Error::other("Project recovery is incomplete."));
        }
        let dir = File::from(open(root, directory(), Mode::empty())?);
        let mut removed = read_ids(&dir, &key)?;
        removed.extend(ids);
        let name = format!("{STAGING}{key}");
        mkdirat(&dir, &name, Mode::RWXU)?;
        let stage = child(&dir, &name)?;
        let result = (|| -> io::Result<()> {
            let temp = profile.path().file_name().ok_or(ErrorKind::InvalidInput)?;
            let source = statat(&dir, temp, AtFlags::SYMLINK_NOFOLLOW)?;
            let expected = fstat(profile.as_file())?;
            if (source.st_dev, source.st_ino) != (expected.st_dev, expected.st_ino) {
                return Err(ErrorKind::PermissionDenied.into());
            }
            renameat(&dir, temp, &stage, PROFILE)?;
            profile.disable_cleanup(true);
            fsync(&stage)?;
            fsync(&dir)?;
            stage_history(&dir, &stage, &key, &removed)?;
            let mut file = File::from(openat(
                &stage,
                IDS,
                OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
                Mode::RUSR | Mode::WUSR,
            )?);
            file.write_all(&serde_json::to_vec(&removed)?)?;
            fsync(file)?;
            fsync(&stage)?;
            renameat(&stage, PROFILE, &dir, PROFILE)?;
            Ok(())
        })();
        if result.is_ok() {
            self.remember(&key, removed);
            // The profile rename is irreversible. Keep the journal for startup
            // recovery and retire the live slots even if the final sync fails.
            if let Err(error) = fsync(&dir).and_then(|_| fsync(&stage)) {
                eprintln!(
                    "Globe replaced the project profile but couldn’t sync it. Restart to recover it. {error}"
                );
                return Ok(());
            }
        }
        if let Err(error) = finish(&dir, &stage, &key) {
            eprintln!("Couldn’t finish project deletion for {key}: {error}");
            if result.is_err() {
                self.blocked.insert(key);
                return Err(io::Error::other(
                    "Couldn’t restore project history. Restart Globe to recover it.",
                ));
            }
        }
        result
    }
}

fn stage_history(root: &File, stage: &File, key: &str, ids: &HashSet<String>) -> io::Result<()> {
    let mut folders = Vec::new();
    for version in VERSIONS {
        let parent = match child(root, "threads").and_then(|dir| child(&dir, version)) {
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            result => result?,
        };
        if present(&parent, key)? {
            check_reviewed(&child(&parent, key)?, version, ids)?;
            folders.push((parent, version));
        }
    }
    // Startup reclaims unfinished worktrees when their thread has no metadata.
    if present(root, "making")? {
        let making = child(root, "making")?;
        for entry in Dir::read_from(&making)? {
            if let Some(id) = entry?
                .file_name()
                .to_str()
                .ok()
                .and_then(|s| s.strip_suffix(".json"))
                && ids.contains(id)
            {
                return Err(io::Error::other("A thread is still preparing a worktree."));
            }
        }
    }
    for (parent, version) in folders {
        renameat_with(&parent, key, stage, version, RenameFlags::NOREPLACE)?;
        fsync(&parent)?;
    }
    Ok(())
}

fn check_reviewed(project: &File, version: &str, ids: &HashSet<String>) -> io::Result<()> {
    for entry in Dir::read_from(project)? {
        let entry = entry?;
        let name = entry
            .file_name()
            .to_str()
            .map_err(|_| ErrorKind::InvalidData)?;
        if matches!(name, "." | "..") {
            continue;
        }
        let info = statat(project, name, AtFlags::SYMLINK_NOFOLLOW)?;
        let kind = FileType::from_raw_mode(info.st_mode);
        let id = match version {
            "v1" if kind.is_file() => name.strip_suffix(".json"),
            "v2" if kind.is_dir() => Some(name.split_once(".kept-").map_or(name, |(id, _)| id)),
            _ => None,
        };
        let id = id.filter(|id| valid(id)).ok_or(ErrorKind::InvalidData)?;
        if !ids.contains(id) {
            return Err(io::Error::other(
                "The saved project has threads outside this review. Reload it before deleting.",
            ));
        }
    }
    Ok(())
}

fn recover(root: &Path, key: &str) -> io::Result<HashSet<String>> {
    let dir = File::from(open(root, directory(), Mode::empty())?);
    let name = format!("{STAGING}{key}");
    if present(&dir, &name)? {
        let stage = child(&dir, &name)?;
        finish(&dir, &stage, key)?;
    }
    read_ids(&dir, key)
}

impl super::Archive {
    pub fn deleted_ids(profile: &Path, project: &Path) -> io::Result<HashSet<String>> {
        let dir = match open(profile, directory(), Mode::empty()) {
            Ok(dir) => File::from(dir),
            Err(Errno::NOENT) => return Ok(HashSet::new()),
            Err(error) => return Err(error.into()),
        };
        let key = space_id(project);
        if present(&dir, &format!("{STAGING}{key}"))? {
            return Err(io::Error::other(
                "Restart Globe to finish recovering the deleted project.",
            ));
        }
        read_ids(&dir, &key)
    }
}

fn read_ids(dir: &File, key: &str) -> io::Result<HashSet<String>> {
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file = match openat(dir, format!("{DELETED}{key}"), flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(Errno::NOENT) => return Ok(HashSet::new()),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(ErrorKind::InvalidData.into());
    }
    let ids: HashSet<String> = serde_json::from_reader(io::BufReader::new(file))?;
    if !ids.iter().all(|id| valid(id)) {
        return Err(ErrorKind::InvalidData.into());
    }
    Ok(ids)
}

fn finish(dir: &File, stage: &File, key: &str) -> io::Result<()> {
    if present(stage, PROFILE)? {
        for version in VERSIONS {
            if present(stage, version)? {
                child(stage, version)?;
                let parent = child(&child(dir, "threads")?, version)?;
                renameat_with(stage, version, &parent, key, RenameFlags::NOREPLACE)?;
                fsync(parent)?;
            }
        }
        if present(stage, IDS)? {
            unlinkat(stage, IDS, AtFlags::empty())?;
        }
        fsync(stage)?;
        unlinkat(stage, PROFILE, AtFlags::empty())?;
    } else {
        let ledger = format!("{DELETED}{key}");
        if present(stage, IDS)? {
            renameat(stage, IDS, dir, &ledger)?;
            fsync(dir)?;
        }
        if present(dir, &ledger)? {
            for version in VERSIONS {
                if present(stage, version)? {
                    purge(stage, version)?;
                }
            }
        }
    }
    fsync(stage)?;
    unlinkat(dir, format!("{STAGING}{key}"), AtFlags::REMOVEDIR)?;
    fsync(dir)?;
    Ok(())
}

/// Keep cleanup relative to pinned folders, even after a crash or a link swap.
fn purge(parent: &File, name: impl rustix::path::Arg + Copy) -> io::Result<()> {
    let folder = child(parent, name)?;
    if fstat(&folder)?.st_dev != fstat(parent)?.st_dev {
        return Err(ErrorKind::PermissionDenied.into());
    }
    for entry in Dir::read_from(&folder)? {
        let entry = entry?;
        let item = entry.file_name();
        if matches!(item.to_bytes(), b"." | b"..") {
            continue;
        }
        let info = statat(&folder, item, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(info.st_mode).is_dir() {
            purge(&folder, item)?;
        } else {
            unlinkat(&folder, item, AtFlags::empty())?;
        }
    }
    unlinkat(parent, name, AtFlags::REMOVEDIR)?;
    Ok(())
}
