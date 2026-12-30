//! Every file Globe saves goes through here. Threads and settings hold
//! conversations and tokens, so only their owner can read them. `clippy.toml`
//! rejects the standard library's ways to create a file, which let everyone.
use std::{
    fs,
    io::{self, BufWriter, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
};
use tempfile::NamedTempFile;

// A concurrent fork can hold a copy of the descriptor until exec. Closing
// our copy alone would leave the next profile edit blocked in that interval.
pub(crate) struct ProfileLock(fs::File);

impl ProfileLock {
    pub(crate) fn acquire(directory: fs::File) -> Result<Self, fs::TryLockError> {
        directory.try_lock()?;
        Ok(Self(directory))
    }
}

impl Drop for ProfileLock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// A discarded attachment may wait for earlier saves. Resolve its directories
/// under the trusted profile again without following a replacement link.
pub(crate) fn remove_attachment(root: &Path, file: &Path) -> io::Result<()> {
    use rustix::fs::{AtFlags, Mode, OFlags, open, openat, unlinkat};
    let invalid = io::ErrorKind::InvalidInput;
    let relative = file.strip_prefix(root).map_err(|_| invalid)?;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY;
    let mut dir = open(root, flags, Mode::empty())?;
    for component in relative.parent().ok_or(invalid)?.components() {
        let std::path::Component::Normal(name) = component else {
            return Err(invalid.into());
        };
        dir = openat(&dir, name, flags | OFlags::NOFOLLOW, Mode::empty())?;
    }
    unlinkat(&dir, relative.file_name().ok_or(invalid)?, AtFlags::empty())?;
    Ok(())
}

pub(crate) fn read_private<T: Default + serde::de::DeserializeOwned>(
    data: &Path,
    name: &str,
    limit: u64,
) -> io::Result<T> {
    use globe_core::workspace_files::{open_file, open_root};
    use std::io::{BufReader, Read};

    let uid = rustix::process::geteuid().as_raw();
    let dir = match open_root(data) {
        Ok(dir) => dir,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e),
    };
    let meta = dir.metadata()?;
    if meta.uid() != uid || meta.mode() & 0o022 != 0 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let file = match open_file(&dir, name.as_ref()) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(T::default()),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if meta.uid() != uid || meta.nlink() != 1 || meta.mode() & 0o077 != 0 || meta.len() > limit {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(serde_json::from_reader(BufReader::new(
        file.take(limit + 1),
    ))?)
}

pub fn save_document(
    root: &Path,
    pictures: &Path,
    picture: &globe_core::session::Picture,
    bytes: &[u8],
) -> io::Result<()> {
    let invalid = io::ErrorKind::InvalidInput;
    if picture
        .document
        .as_ref()
        .is_none_or(|doc| doc.size_bytes != bytes.len())
    {
        return Err(invalid.into());
    }
    let path = picture.path(pictures).ok_or(invalid)?;
    let folder = path.parent().ok_or(invalid)?;
    private_folder(root, folder, true)?;
    let file = prepare(folder, |out| out.write_all(bytes))?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    Ok(())
}

pub(crate) fn private_folder(
    root: &Path,
    folder: &Path,
    create: bool,
) -> io::Result<fs::Permissions> {
    let mut path = root.to_owned();
    if create {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&path)?;
    }
    for component in folder
        .strip_prefix(&path)
        .map_err(|_| io::ErrorKind::InvalidInput)?
        .components()
    {
        let std::path::Component::Normal(part) = component else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        path.push(part);
        if create
            && let Err(e) = fs::DirBuilder::new().mode(0o700).create(&path)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e);
        }
        let meta = fs::symlink_metadata(&path)?;
        if !meta.is_dir() || (path == folder && meta.mode() & 0o077 != 0) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        if path == folder {
            return Ok(meta.permissions());
        }
    }
    Err(io::ErrorKind::InvalidInput.into())
}

/// Writes a complete, private file without a name in `directory`. Persist it over
/// the previous version, which stays intact if writing fails or Globe crashes.
pub fn prepare(
    directory: &Path,
    write: impl FnOnce(&mut BufWriter<&mut NamedTempFile>) -> io::Result<()>,
) -> io::Result<NamedTempFile> {
    fs::create_dir_all(directory)?;
    // On the same volume as the destination, so that replacing it is one step.
    let mut file = NamedTempFile::new_in(directory)?;
    // With the default 8 KiB, most of a large save goes to write calls.
    let mut writer = BufWriter::with_capacity(256 << 10, &mut file);
    write(&mut writer)?;
    writer.flush()?;
    drop(writer);
    Ok(file)
}

/// Adds to the end of a private file, which it makes if need be, and waits
/// until the disk has it. After an error, some of it may be there.
#[expect(clippy::disallowed_methods, reason = "the mode keeps it private")]
pub fn append(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

/// Renames a file or folder out of the way, never over another one.
pub fn set_aside(path: &Path) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let mut names = (1..).map(|n| path.with_file_name(format!("{name}.kept-{n}")));
    match names.find(|path| !path.exists()) {
        Some(free) => fs::rename(path, free),
        None => Err(io::ErrorKind::AlreadyExists.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fork_inheriting_the_profile_does_not_block_the_next_save() {
        let data = tempfile::tempdir().unwrap();
        let open = || fs::File::open(data.path()).unwrap();
        let directory = open();
        let inherited = directory.try_clone().unwrap();
        let lock = ProfileLock::acquire(directory).unwrap();
        assert!(matches!(
            ProfileLock::acquire(open()),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(lock);
        ProfileLock::acquire(open()).unwrap();
        drop(inherited);
    }
}
