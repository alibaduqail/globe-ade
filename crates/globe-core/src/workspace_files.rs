//! Descriptor-relative reads and edits shared by the desktop and the project listener.
pub mod edit;

use rustix::fs::{AtFlags, FileType, Mode, OFlags, open, openat, statat};
use sha2::{Digest, Sha256};
use std::{
    ffi::OsStr,
    fs::File,
    io,
    path::{Component, Path},
};

pub const MAX_TEXT: usize = 4 * 1024 * 1024;
/// Text whose lines are this long is data or packed code, and slow to lay out.
const LONG_LINE: usize = 10_000;

pub fn packed(data: &[u8]) -> bool {
    data.split(|byte| *byte == b'\n')
        .any(|line| line.len() > LONG_LINE)
}

fn flags() -> OFlags {
    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY
}

pub fn open_root(root: &Path) -> io::Result<File> {
    Ok(File::from(open(
        root,
        flags() | OFlags::DIRECTORY,
        Mode::empty(),
    )?))
}

fn invalid() -> io::Error {
    io::Error::other("Choose a regular file inside this folder.")
}

/// A physical, absolute workspace path. The listener also rejects links in
/// the ancestors of a project that may have moved since it was registered.
pub fn open_physical_root(root: &Path) -> io::Result<File> {
    let relative = root.strip_prefix("/").map_err(|_| invalid())?;
    descend(open_root(Path::new("/"))?, relative)
}

// Keep each parent open until the next one is pinned. Replacing a directory
// with a link during the walk cannot redirect a read.
fn descend(mut dir: File, path: &Path) -> io::Result<File> {
    for component in path.components() {
        let Component::Normal(name) = component else {
            return Err(invalid());
        };
        dir = File::from(openat(
            &dir,
            name,
            flags() | OFlags::DIRECTORY,
            Mode::empty(),
        )?);
    }
    Ok(dir)
}

pub fn open_parent<'a>(root: &File, path: &'a Path) -> io::Result<(File, &'a OsStr)> {
    let parent = path.parent().ok_or_else(invalid)?;
    let name = path.file_name().ok_or_else(invalid)?;
    Ok((descend(root.try_clone()?, parent)?, name))
}

/// Only one name relative to an already opened parent. Skip devices and
/// pipes before opening, then check what the descriptor actually refers to.
pub fn open_file(parent: &File, name: &OsStr) -> io::Result<File> {
    if Path::new(name).file_name() != Some(name) {
        return Err(invalid());
    }
    let info = statat(parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if !FileType::from_raw_mode(info.st_mode).is_file() {
        return Err(invalid());
    }
    let file = File::from(openat(parent, name, flags(), Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(invalid());
    }
    Ok(file)
}

pub fn open_relative(root: &File, path: &Path) -> io::Result<File> {
    let (parent, name) = open_parent(root, path)?;
    open_file(&parent, name)
}

/// The identifier used by T3's conditional file saves. JavaScript's string
/// length is in UTF-16 code units, while the digest covers the UTF-8 bytes.
pub fn revision(text: &str) -> String {
    use std::fmt::Write as _;
    let mut id = format!("{}:", text.encode_utf16().count());
    for byte in Sha256::digest(text.as_bytes()) {
        write!(id, "{byte:02x}").expect("writing to a string");
    }
    id
}
