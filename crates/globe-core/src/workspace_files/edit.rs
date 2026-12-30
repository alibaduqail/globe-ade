//! Explicit saves of a complete local text file. Run off the window thread.
mod metadata;
mod save;
#[cfg(test)]
mod tests;

use super::{MAX_TEXT, open_file, open_parent, open_root, packed};
use crate::git::{self, Workspace};
use rustix::fs::{Access, AtFlags, accessat};
use std::{
    ffi::OsStr,
    fs::{File, Metadata},
    io::{self, Read},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Keep the descriptors open for the life of the edit. Even an unlinked
/// original cannot donate its inode number to a replacement in that time.
#[derive(Clone, PartialEq, Eq)]
pub struct Snapshot(Arc<Version>);

pub enum Saved {
    Written(Snapshot),
    Changed(Snapshot),
}

#[derive(PartialEq, Eq)]
struct Version {
    target: Target,
    file: Source,
}

#[derive(PartialEq, Eq)]
struct Target {
    workspace: Workspace,
    folder: PathBuf,
    checkout: Option<git::CheckoutIdentity>,
    path: PathBuf,
    root: Open,
    parent: Open,
}

#[derive(PartialEq, Eq)]
struct Source {
    open: Open,
    attributes: Vec<u8>,
    raw: String,
    /// Only CRLF files need a second copy for the editor.
    normalized: Option<String>,
}

struct Open {
    fd: File,
    info: Metadata,
}

impl Open {
    fn new(fd: File) -> io::Result<Self> {
        Ok(Self {
            info: fd.metadata()?,
            fd,
        })
    }

    fn same_inode(&self, other: &Metadata) -> bool {
        self.info.dev() == other.dev() && self.info.ino() == other.ino()
    }

    fn same_permissions(&self, other: &Metadata) -> bool {
        self.info.mode() == other.mode()
            && self.info.uid() == other.uid()
            && self.info.gid() == other.gid()
    }
}

impl PartialEq for Open {
    fn eq(&self, other: &Self) -> bool {
        self.same_inode(&other.info) && self.same_permissions(&other.info)
    }
}

impl Eq for Open {}

pub fn read(workspace: &Workspace, preview_root: &Path, path: &Path) -> Result<Snapshot, String> {
    // Compare two checked paths. A worktree's stored path may use an alias
    // such as /var, while Git returned its physical path to the preview.
    let folder = workspace.check()?.into_path();
    if !folder.is_absolute() || folder != preview_root {
        return Err("The working folder changed. Open the file again.".into());
    }
    if folder
        .iter()
        .chain(path)
        .any(|name| name.eq_ignore_ascii_case(".git"))
    {
        return Err("Globe can’t edit Git’s own files.".into());
    }
    let opening = |e| format!("Couldn’t edit the file. {e}");
    let root = open_root(&folder).map_err(opening)?;
    let (parent, name) = open_parent(&root, path).map_err(opening)?;
    let checkout = git::checkout_identity(&folder)?;
    let open = || -> io::Result<Version> {
        let file = Source::read(&parent, name)?;
        let target = Target {
            workspace: workspace.clone(),
            folder,
            checkout,
            path: path.to_owned(),
            root: Open::new(root)?,
            parent: Open::new(parent)?,
        };
        Ok(Version { target, file })
    };
    open().map(|v| Snapshot(Arc::new(v))).map_err(opening)
}

impl Snapshot {
    /// Exact UTF-8 on disk, including any byte order mark and CRLF endings.
    pub fn raw(&self) -> &str {
        &self.0.file.raw
    }

    /// Editor text without the byte order mark and with LF line endings.
    pub fn text(&self) -> &str {
        let file = &self.0.file;
        file.normalized
            .as_deref()
            .unwrap_or_else(|| without_bom(&file.raw))
    }

    /// Validate an edit and preview the exact text that save would write.
    pub fn encoded(&self, editor_text: &str) -> io::Result<String> {
        self.0.file.encode(editor_text)
    }

    pub fn matches_preview(&self, preview: &str) -> bool {
        let file = &self.0.file;
        preview == file.raw
            || file.raw.starts_with('\u{feff}') == preview.starts_with('\u{feff}')
                && file.normalized.as_deref() == Some(without_bom(preview))
    }

    pub fn same_target(&self, other: &Self) -> bool {
        self.0.target == other.0.target
    }
}

fn without_bom(s: &str) -> &str {
    s.strip_prefix('\u{feff}').unwrap_or(s)
}

impl Source {
    fn read(parent: &File, name: &OsStr) -> io::Result<Self> {
        let open = Open::new(open_file(parent, name)?)?;
        let info = &open.info;
        if info.nlink() != 1 {
            return Err(io::Error::other("This file has more than one name."));
        }
        if info.uid() != rustix::process::geteuid().as_raw() || info.mode() & 0o7200 != 0o200 {
            return Err(io::Error::other(
                "Choose a writable file you own with ordinary permissions.",
            ));
        }
        accessat(parent, name, Access::WRITE_OK, AtFlags::SYMLINK_NOFOLLOW)?;
        let attributes = metadata::attributes(&open.fd, info)?;
        let mut data = Vec::new();
        (&open.fd)
            .take(MAX_TEXT as u64 + 1)
            .read_to_end(&mut data)?;
        check_text(&data)?;
        let after = open_file(parent, name)?.metadata()?;
        if !open.same_inode(&after)
            || info.len() != data.len() as u64
            || after.len() != info.len()
            || after.nlink() != 1
            || !open.same_permissions(&after)
            || (info.ctime(), info.ctime_nsec()) != (after.ctime(), after.ctime_nsec())
        {
            return Err(io::Error::other(
                "The file changed while Globe was reading it. Try again.",
            ));
        }
        let raw = String::from_utf8(data)
            .map_err(|_| io::Error::other("Only UTF-8 text can be edited here."))?;
        let body = without_bom(&raw);
        let normalized = if body.contains('\r') {
            let lf = body.replace("\r\n", "\n");
            if lf.contains('\r') || lf.replace('\n', "\r\n") != body {
                return Err(io::Error::other(
                    "This file has mixed or unsupported line endings.",
                ));
            }
            Some(lf)
        } else {
            None
        };
        Ok(Self {
            open,
            attributes,
            raw,
            normalized,
        })
    }

    fn encode(&self, text: &str) -> io::Result<String> {
        if text.contains('\r') || !self.raw.starts_with('\u{feff}') && text.starts_with('\u{feff}')
        {
            return Err(io::Error::other(
                "Use plain text with LF line endings in the editor.",
            ));
        }
        check_text(text.as_bytes())?;
        let mut raw = String::new();
        if self.raw.starts_with('\u{feff}') {
            raw.push('\u{feff}');
        }
        if self.normalized.is_some() {
            raw.push_str(&text.replace('\n', "\r\n"));
        } else {
            raw.push_str(text);
        }
        check_text(raw.as_bytes())?;
        Ok(raw)
    }
}

fn check_text(data: &[u8]) -> io::Result<()> {
    if data.len() > MAX_TEXT || packed(data) {
        return Err(io::Error::other(
            "The file or one of its lines is too long to edit here.",
        ));
    }
    if data
        .iter()
        .any(|&b| b.is_ascii_control() && !matches!(b, b'\n' | b'\r' | b'\t'))
    {
        return Err(io::Error::other("Binary files can’t be edited here."));
    }
    Ok(())
}
