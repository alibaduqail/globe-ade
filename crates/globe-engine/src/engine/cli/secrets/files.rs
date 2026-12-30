use super::{Field, Secret};
use rustix::fs::{AtFlags, Dir, FileType, Mode, OFlags, fstat, open, openat, statat, unlinkat};
use serde_json::{Value, json};
use std::{
    fs::{DirBuilder, File},
    io::{self, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
};
use uuid::Uuid;

const FOLDER: &str = "secret-files";

pub(super) struct Files {
    directory: File,
    active: Vec<(String, File)>,
}

impl Drop for Files {
    fn drop(&mut self) {
        for (name, file) in &self.active {
            unlink_owned(&self.directory, name, file);
        }
    }
}

fn unlink_owned(folder: &File, name: &str, file: &File) {
    if let Ok(opened) = fstat(file)
        && let Ok(current) = statat(folder, name, AtFlags::SYMLINK_NOFOLLOW)
        && (opened.st_dev, opened.st_ino) == (current.st_dev, current.st_ino)
    {
        let _ = unlinkat(folder, name, AtFlags::empty());
    }
}

fn directory(root: &Path) -> io::Result<File> {
    let folder = File::from(open(
        root.join(FOLDER),
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::DIRECTORY | OFlags::NOFOLLOW,
        Mode::empty(),
    )?);
    let info = folder.metadata()?;
    if !root.is_absolute() || info.mode() & 0o077 != 0 || info.uid() != root.metadata()?.uid() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(folder)
}

pub(super) fn save(
    root: &Path,
    fields: Option<&[Field]>,
    values: Vec<Option<Secret>>,
) -> io::Result<(Files, Value)> {
    if !root.is_absolute() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let folder = root.join(FOLDER);
    if let Err(e) = DirBuilder::new().mode(0o700).create(&folder)
        && e.kind() != io::ErrorKind::AlreadyExists
    {
        return Err(e);
    }
    let mut files = Files {
        directory: directory(root)?,
        active: Vec::new(),
    };
    let mut reply = json!({"status":"saved"});
    for (index, value) in values.into_iter().enumerate() {
        let Some(value) = value else { continue };
        let name = format!("{}.secret", Uuid::new_v4());
        let path = folder.join(&name);
        let file = File::from(openat(
            &files.directory,
            name.as_str(),
            OFlags::WRONLY | OFlags::CLOEXEC | OFlags::CREATE | OFlags::EXCL | OFlags::NOFOLLOW,
            Mode::RUSR | Mode::WUSR,
        )?);
        files.active.push((name, file));
        let (_, output) = files.active.last_mut().ok_or(io::ErrorKind::NotFound)?;
        output.try_lock()?;
        if output.metadata()?.nlink() != 1 {
            return Err(io::ErrorKind::NotFound.into());
        }
        output.write_all(value.as_bytes())?;
        let path = path.to_str().ok_or(io::ErrorKind::InvalidInput)?;
        if let Some(fields) = fields {
            let field = fields.get(index).ok_or(io::ErrorKind::InvalidInput)?;
            reply["files"][&field.name] = json!(path);
        } else {
            reply["file"] = json!(path);
        }
    }
    Ok((files, reply))
}

/// Reclaim files left by a crash. A live grant holds its lock until unlink.
pub fn cleanup(root: &Path) {
    let Ok(folder) = directory(root) else { return };
    let Ok(entries) = Dir::read_from(&folder) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(name) = entry.file_name().to_str() else {
            continue;
        };
        let Some(id) = name.strip_suffix(".secret") else {
            continue;
        };
        if !Uuid::try_parse(id).is_ok_and(|uuid| uuid.to_string() == id) {
            continue;
        }
        if let Ok(info) = statat(&folder, name, AtFlags::SYMLINK_NOFOLLOW)
            && FileType::from_raw_mode(info.st_mode).is_file()
            && let Ok(handle) = openat(
                &folder,
                name,
                OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOFOLLOW,
                Mode::empty(),
            )
            && let file = File::from(handle)
            && file.try_lock().is_ok()
        {
            unlink_owned(&folder, name, &file);
        }
    }
}
