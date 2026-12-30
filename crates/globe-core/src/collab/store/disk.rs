use super::Data;
use rustix::fs::{Mode, OFlags};
use std::{
    fs::{self, File},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
};
use tempfile::NamedTempFile;

const PRIVATE: &str = "Globe needs a private team folder and files in its profile.";
const WRITE: &str = "Couldn’t save the team's changes.";
const LIMIT: usize = 12 * 1024 * 1024;
const INDEX: &str = "TEAM.json";

fn folder(dir: &Path) -> Result<(), String> {
    let m = fs::symlink_metadata(dir).map_err(|_| PRIVATE)?;
    if !m.is_dir() || m.mode() & 0o077 != 0 || m.uid() != rustix::process::geteuid().as_raw() {
        return Err(PRIVATE.into());
    }
    Ok(())
}

fn read(dir: &Path, name: &str, limit: usize) -> Result<Vec<u8>, String> {
    folder(dir)?;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let file =
        File::from(rustix::fs::open(dir.join(name), flags, Mode::empty()).map_err(|_| PRIVATE)?);
    let m = file.metadata().map_err(|_| PRIVATE)?;
    if !m.is_file()
        || m.nlink() != 1
        || m.mode() & 0o077 != 0
        || m.uid() != rustix::process::geteuid().as_raw()
        || m.len() > limit as u64
    {
        return Err(PRIVATE.into());
    }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| PRIVATE)?;
    if bytes.len() > limit {
        return Err(PRIVATE.into());
    }
    Ok(bytes)
}

pub(super) fn load(dir: &Path) -> Result<Data, String> {
    serde_json::from_slice(&read(dir, INDEX, LIMIT)?)
        .map_err(|_| "This team file is damaged or from an incompatible version of Globe.".into())
}

fn save(dir: &Path, bytes: &[u8]) -> Result<NamedTempFile, String> {
    let mut tmp = NamedTempFile::new_in(dir).map_err(|_| WRITE)?;
    tmp.write_all(bytes).map_err(|_| WRITE)?;
    tmp.as_file().sync_all().map_err(|_| WRITE)?;
    Ok(tmp)
}

pub(super) fn persist(dir: &Path, state: &Data, first: bool) -> Result<(), String> {
    if first {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|_| PRIVATE)?;
    }
    folder(dir)?;
    let bytes = serde_json::to_vec(state).map_err(|_| WRITE)?;
    if bytes.len() > LIMIT {
        return Err("Team history has reached its size limit.".into());
    }
    let tmp = save(dir, &bytes)?;
    if first {
        tmp.persist_noclobber(dir.join(INDEX)).map_err(
            |_| "Couldn’t create a new team here. This profile may already have a team.",
        )?;
    } else {
        tmp.persist(dir.join(INDEX)).map_err(|_| WRITE)?;
    }
    Ok(())
}

pub(super) fn attachment(dir: &Path, id: u64, size: u64) -> Result<String, String> {
    use base64::prelude::*;
    let bytes = read(dir, &format!("post-{id}"), super::FILE_LIMIT)?;
    if bytes.len() as u64 != size {
        return Err("This attachment is unavailable.".into());
    }
    Ok(BASE64_STANDARD.encode(bytes))
}

pub(super) fn upload(dir: &Path, id: u64, bytes: &[u8]) -> Result<(), String> {
    folder(dir)?;
    save(dir, bytes)?
        .persist(dir.join(format!("post-{id}")))
        .map_err(|_| WRITE)?;
    Ok(())
}
