//! Settings that can open a listener or register server projects. An absent
//! file means nothing was enabled. A damaged or redirected file stays put.
use globe_core::workspace_files::{open_file, open_root};
use serde::de::DeserializeOwned;
use std::{
    fs::File,
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::Path,
};

pub(crate) fn open(data: &Path, name: &str, limit: u64) -> io::Result<Option<File>> {
    let parent = match open_root(data) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let info = parent.metadata()?;
    if info.uid() != rustix::process::geteuid().as_raw() || info.mode() & 0o022 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let file = match open_file(&parent, name.as_ref()) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    let metadata = file.metadata()?;
    if metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.nlink() != 1
        || metadata.mode() & 0o022 != 0
        || metadata.len() > limit
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(Some(file))
}

pub(crate) fn read<T: Default + DeserializeOwned>(
    data: &Path,
    name: &str,
    limit: u64,
) -> io::Result<T> {
    let Some(file) = open(data, name, limit)? else {
        return Ok(T::default());
    };
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&bytes)?)
}
