use super::{MAX_WIDGETS, OFFLINE, UNREADABLE, Widget};
use crate::saved_file;
use jiff::Timestamp;
use rustix::fs::{Mode, OFlags, open};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{self, Metadata},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_BYTES: usize = 1 << 20;
const UNSAVED: &str = "Could not save Home Screen widgets. Check disk space and permissions.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    project: String,
    widgets: Vec<Widget>,
}

#[derive(Serialize)]
struct Snapshot<'a> {
    project: &'a str,
    widgets: &'a [Widget],
}

pub(super) struct File<'a> {
    root: &'a Path,
    project: String,
    path: PathBuf,
    directory: (u64, u64),
    previous: Option<Metadata>,
}

fn directory(root: &Path) -> io::Result<(u64, u64)> {
    let meta = root.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok((meta.dev(), meta.ino()))
}

fn private(meta: &Metadata) -> bool {
    meta.is_file()
        && meta.uid() == rustix::process::geteuid().as_raw()
        && meta.nlink() == 1
        && meta.mode() & 0o777 == 0o600
        && meta.len() <= MAX_BYTES as u64
}

fn version(meta: &Metadata) -> (u64, u64, u64, i64, i64) {
    (
        meta.dev(),
        meta.ino(),
        meta.len(),
        meta.mtime(),
        meta.mtime_nsec(),
    )
}

fn valid_date(date: &str) -> bool {
    date.len() == 24
        && date
            .parse::<Timestamp>()
            .is_ok_and(|stamp| format!("{stamp:.3}") == date)
}

impl<'a> File<'a> {
    pub(super) fn load(root: &'a Path, project: String) -> Result<(Self, Vec<Widget>), String> {
        let mut file = Self {
            root,
            path: root.join(format!("home-widgets-{project}.json")),
            directory: directory(root).map_err(|_| UNREADABLE)?,
            project,
            previous: None,
        };
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW;
        let source = match open(&file.path, flags, Mode::empty()) {
            Ok(fd) => fs::File::from(fd),
            Err(rustix::io::Errno::NOENT) => return Ok((file, Vec::new())),
            Err(_) => return Err(UNREADABLE.into()),
        };
        let meta = source.metadata().map_err(|_| UNREADABLE)?;
        if !private(&meta) {
            return Err(UNREADABLE.into());
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        source
            .take(MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| UNREADABLE)?;
        if bytes.len() as u64 != meta.len() {
            return Err(UNREADABLE.into());
        }
        let saved: Saved = serde_json::from_slice(&bytes).map_err(|_| UNREADABLE)?;
        let mut ids = HashSet::new();
        if saved.project != file.project
            || saved.widgets.len() > MAX_WIDGETS
            || saved.widgets.iter().any(|w| {
                !w.id
                    .strip_prefix("home-widget:")
                    .is_some_and(|id| Uuid::try_parse(id).is_ok_and(|uuid| uuid.to_string() == id))
                    || !ids.insert(&w.id)
                    || w.thread_id.trim().is_empty()
                    || w.title.trim().is_empty()
                    || w.title.encode_utf16().count() > 60
                    || !(1..=12).contains(&w.elements.len())
                    || !valid_date(&w.created_at)
                    || !valid_date(&w.updated_at)
                    || w.updated_at < w.created_at
            })
        {
            return Err(UNREADABLE.into());
        }
        file.previous = Some(meta);
        Ok((file, saved.widgets))
    }

    pub(super) fn save(
        &self,
        widgets: &[Widget],
        current: impl FnOnce() -> bool,
    ) -> Result<(), String> {
        let bytes = serde_json::to_vec(&Snapshot {
            project: &self.project,
            widgets,
        })
        .map_err(|_| UNSAVED)?;
        if bytes.len() > MAX_BYTES {
            return Err("Home Screen widgets use too much space. Shorten or delete one.".into());
        }
        let temp =
            saved_file::prepare(self.root, |out| out.write_all(&bytes)).map_err(|_| UNSAVED)?;
        temp.as_file().sync_all().map_err(|_| UNSAVED)?;
        if !current() {
            return Err(OFFLINE.into());
        }
        if directory(self.root).ok() != Some(self.directory) {
            return Err(UNSAVED.into());
        }
        if let Some(before) = &self.previous {
            let meta = self.path.symlink_metadata().map_err(|_| UNSAVED)?;
            if !private(&meta) || version(&meta) != version(before) {
                return Err(UNSAVED.into());
            }
        }
        if self.previous.is_some() {
            temp.persist(&self.path).map_err(|_| UNSAVED)?;
        } else {
            temp.persist_noclobber(&self.path).map_err(|_| UNSAVED)?;
        }
        Ok(())
    }
}
