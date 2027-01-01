//! Reads and writes the files of a checkout as they are, one folder at a time and
//! through no link. Git would convert line ends, or run a filter.
use super::objects::{Changes, LINK};
use crate::{
    readable::visible,
    workspace_files::{open_file, open_parent, open_physical_root},
};
use rustix::{
    fs::{
        AtFlags, FileType, Mode, OFlags, mkdirat, openat, readlinkat, statat, symlinkat, unlinkat,
    },
    io::Errno,
};
use std::{
    collections::BTreeMap,
    ffi::OsStr,
    fs::File,
    io::{self, Read, Write},
    path::{Component, Path},
};

pub(super) const BAD_PATH: &str =
    "A changed file has a name that can’t move safely. Rename it, then try again.";
const FAILED: &str = "Globe couldn’t read a changed file. Check its permissions, then try again.";

/// Git's own folder, also as macOS and Windows would read a name.
fn git_folder(part: &str) -> bool {
    let plain: String = part
        .chars()
        .filter(|c| !crate::readable::hidden(*c))
        .collect();
    let plain = plain.trim_end_matches(['.', ' ']);
    plain.eq_ignore_ascii_case(".git") || plain.eq_ignore_ascii_case("git~1")
}

/// A relative path that names one file in the checkout, and shows all of itself.
pub(super) fn check_path(path: &str) -> Result<(), String> {
    let odd = |part: &str| matches!(part, "" | "." | "..") || git_folder(part);
    if path.len() > 1024 || path.contains(char::is_control) || visible(path) != path {
        return Err(BAD_PATH.into());
    }
    if path.split('/').any(odd) {
        return Err(BAD_PATH.into());
    }
    Ok(())
}

/// A link may only lead to somewhere in the checkout. Anything else would be
/// another file on the other computer.
pub(super) fn check_link(path: &str, to: &[u8]) -> Result<(), String> {
    let inside = || {
        let to = std::str::from_utf8(to).ok()?;
        if to.is_empty() || to.len() > 1024 || to.contains(char::is_control) {
            return None;
        }
        let mut depth = path.split('/').count() - 1;
        for part in Path::new(to).components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => depth = depth.checked_sub(1)?,
                Component::Normal(name) if !name.to_str().is_some_and(git_folder) => depth += 1,
                _ => return None,
            }
        }
        Some(())
    };
    inside().ok_or_else(|| {
        format!("{path} is a link that leads out of the checkout, so it can’t move.")
    })
}

pub(super) fn open(root: &Path) -> Result<File, String> {
    open_physical_root(root).map_err(|_| FAILED.into())
}

/// The mode that Git would give the file, and its bytes. Nothing if no file is there,
/// as when a folder or a link has taken the place of its parent.
pub(super) fn read(
    root: &File,
    path: &str,
    most: u64,
) -> Result<Option<(&'static str, Vec<u8>)>, String> {
    let found = || -> io::Result<Option<(&'static str, Vec<u8>)>> {
        let (parent, name) = open_parent(root, Path::new(path))?;
        let info = statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW)?;
        match FileType::from_raw_mode(info.st_mode) {
            FileType::Directory => return Ok(None),
            FileType::Symlink => {
                let to = readlinkat(&parent, name, Vec::new())?;
                return Ok(Some((LINK, to.into_bytes())));
            }
            _ => {}
        }
        let file = open_file(&parent, name)?;
        let info = file.metadata()?;
        if info.len() > most {
            return Err(io::ErrorKind::FileTooLarge.into());
        }
        let mut bytes = Vec::new();
        file.take(info.len() + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != info.len() {
            return Err(io::Error::other("The file changed."));
        }
        let executable = std::os::unix::fs::MetadataExt::mode(&info) & 0o100 != 0;
        Ok(Some((if executable { "100755" } else { "100644" }, bytes)))
    };
    match found() {
        Err(e)
            if matches!(
                Errno::from_io_error(&e),
                Some(Errno::NOENT | Errno::NOTDIR | Errno::LOOP)
            ) =>
        {
            Ok(None)
        }
        Err(e) if e.kind() == io::ErrorKind::FileTooLarge => Err(super::TOO_LARGE.into()),
        other => other.map_err(|_| FAILED.into()),
    }
}

/// Writes a file that isn't there yet.
pub(super) fn create(
    folder: &File,
    name: &OsStr,
    executable: bool,
    bytes: &[u8],
) -> io::Result<()> {
    let flags = OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    // The user's umask takes away what others may not have, as for Git's own files.
    let mode = Mode::from_raw_mode(if executable { 0o777 } else { 0o666 });
    File::from(openat(folder, name, flags, mode)?).write_all(bytes)
}

/// Brings a checkout that is as its index says to how the sender's files were.
pub(super) fn apply(
    root: &Path,
    work: &Changes,
    contents: &BTreeMap<String, Vec<u8>>,
) -> io::Result<()> {
    let root = open_physical_root(root)?;
    // A file can take the place of a folder, so what goes away goes first.
    for (path, change) in work {
        if change.old.is_none() {
            continue;
        }
        let (parent, name) = open_parent(&root, Path::new(path))?;
        unlinkat(&parent, name, AtFlags::empty())?;
        let mut folder = Path::new(path).parent();
        while let Some(path) = folder.filter(|path| !path.as_os_str().is_empty()) {
            let (parent, name) = open_parent(&root, path)?;
            if unlinkat(&parent, name, AtFlags::REMOVEDIR).is_err() {
                break;
            }
            folder = path.parent();
        }
    }
    for (path, change) in work {
        let Some(new) = &change.new else {
            continue;
        };
        let path = Path::new(path);
        let missing = || io::Error::from(io::ErrorKind::InvalidInput);
        let name = path.file_name().ok_or_else(missing)?;
        let bytes = contents.get(&new.id).ok_or_else(missing)?;
        let mut folder = root.try_clone()?;
        for part in path.parent().ok_or_else(missing)?.components() {
            let Component::Normal(part) = part else {
                return Err(missing());
            };
            match mkdirat(&folder, part, Mode::from_raw_mode(0o777)) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
            folder = openat(&folder, part, flags, Mode::empty())?.into();
        }
        if new.mode == LINK {
            symlinkat(bytes.as_slice(), &folder, name)?;
        } else {
            create(&folder, name, new.mode == "100755", bytes)?;
        }
    }
    Ok(())
}
