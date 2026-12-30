//! Managed listeners publish an opaque identity per profile and shared project.
//! Pairing codes, sessions and grants still expire with their listener.
use crate::saved_file;
use rustix::fs::{Mode, OFlags};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
};
use uuid::Uuid;

pub fn project(root: &Path, project: &str) -> io::Result<Uuid> {
    let key = Uuid::parse_str(project).map_err(|_| io::ErrorKind::InvalidInput)?;
    let path = root.join(format!("environment-{key}.id"));
    let read = || -> io::Result<Uuid> {
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
        let file = File::from(rustix::fs::open(&path, flags, Mode::empty())?);
        let meta = file.metadata()?;
        if !meta.is_file() || meta.mode() & 0o077 != 0 || meta.len() != 36 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut text = String::new();
        file.take(37).read_to_string(&mut text)?;
        let id = Uuid::parse_str(&text).map_err(|_| io::ErrorKind::InvalidData)?;
        if id.get_version() != Some(uuid::Version::Random) || id.to_string() != text {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(id)
    };
    match read() {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        result => return result,
    }
    let id = Uuid::new_v4();
    let pending = saved_file::prepare(root, |file| write!(file, "{id}"))?;
    pending.as_file().sync_all()?;
    match pending.persist_noclobber(path.as_path()) {
        Ok(_) => Ok(id),
        Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => read(),
        Err(e) => Err(e.error),
    }
}
