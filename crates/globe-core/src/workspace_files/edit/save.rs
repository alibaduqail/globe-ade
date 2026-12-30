use super::{Saved, Snapshot, Source, Version, metadata, open_file, read};
use rustix::fs::{AtFlags, Mode, OFlags, RenameFlags, openat, renameat_with, unlinkat};
use std::{
    ffi::OsStr,
    fs::{File, Permissions},
    io::{self, Write},
    os::unix::fs::{MetadataExt, PermissionsExt},
    path::PathBuf,
};

impl Snapshot {
    /// A complete, editable replacement at this name can be reviewed. Another
    /// folder or branch must never become the destination by accepting a diff.
    fn checked(&self) -> Result<Self, String> {
        let target = &self.0.target;
        let current = read(&target.workspace, &target.folder, &target.path)?;
        if !self.same_target(&current) {
            return Err(
                "The working folder, branch or commit changed. Open the file again.".into(),
            );
        }
        Ok(current)
    }

    pub fn save(&self, text: &str, still_current: impl Fn() -> bool) -> Result<Saved, String> {
        let Version { target, file } = self.0.as_ref();
        let bytes = self.encoded(text).map_err(|e| e.to_string())?;
        let current = self.checked()?;
        if current != *self {
            return Ok(Saved::Changed(current));
        }
        let parent = &target.parent.fd;
        let name = target.path.file_name().expect("opened a normal component");
        let mut stage = Stage::new(parent)
            .map_err(|e| format!("Couldn’t create a file beside this one. {e}"))?;
        let written = stage
            .write(file, &bytes)
            .map_err(|e| format!("Couldn’t prepare the edit. {e}"))?;
        let current = self.checked()?;
        if current != *self {
            return Ok(Saved::Changed(current));
        }
        if !still_current() {
            return Err("This thread changed working folders. Open the file again.".into());
        }
        let exchange = renameat_with(
            parent,
            stage.name.as_str(),
            parent,
            name,
            RenameFlags::EXCHANGE,
        );
        if let Err(e) = exchange
            && stage.owns_name()
        {
            return Err(format!("Couldn’t exchange the files on this disk. {e}"));
        }

        // From here on the sibling may contain someone else's work. Never
        // blindly undo an exchange or unlink an unverified displaced entry.
        // Another process can still write through a descriptor it kept open.
        stage.keep = true;
        let verify = || -> Result<Snapshot, String> {
            exchange.map_err(|e| e.to_string())?;
            parent.sync_all().map_err(|e| e.to_string())?;
            let now = self.checked()?;
            if now.0.file != written {
                return Err("The file at the original name changed during Save.".into());
            }
            let displaced =
                Source::read(parent, OsStr::new(&stage.name)).map_err(|e| e.to_string())?;
            if &displaced != file {
                return Err(
                    "Your edit reached the original name while another version arrived.".into(),
                );
            }
            unlinkat(parent, stage.name.as_str(), AtFlags::empty()).map_err(|e| e.to_string())?;
            Ok(now)
        };
        verify().map(Saved::Written).map_err(|e| {
            let directory = directory(parent).unwrap_or_else(|| {
                target.workspace.path().join(target.path.parent().expect("file has a parent"))
            });
            let original = directory.join(name);
            let recovery = directory.join(&stage.name);
            format!("Save couldn’t be verified. {e} Check {} and the recovery file {} before continuing.", original.display(), recovery.display())
        })
    }
}

#[cfg(target_os = "macos")]
fn directory(parent: &File) -> Option<PathBuf> {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt};
    let path = rustix::fs::getpath(parent).ok()?;
    Some(OsString::from_vec(path.into_bytes()).into())
}

#[cfg(target_os = "linux")]
fn directory(parent: &File) -> Option<PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", parent.as_raw_fd())).ok()
}

struct Stage<'a> {
    parent: &'a File,
    name: String,
    file: File,
    keep: bool,
}

impl<'a> Stage<'a> {
    fn new(parent: &'a File) -> io::Result<Self> {
        let name = format!(".globe-edit-{}", uuid::Uuid::new_v4());
        let flags =
            OFlags::RDWR | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW;
        let fd = openat(parent, name.as_str(), flags, Mode::RUSR | Mode::WUSR)?;
        Ok(Self {
            parent,
            name,
            file: File::from(fd),
            keep: false,
        })
    }

    fn write(&mut self, original: &Source, bytes: &str) -> io::Result<Source> {
        let private = self.file.metadata()?;
        if private.mode() & 0o7777 != 0o600
            || private.nlink() != 1
            || private.uid() != original.open.info.uid()
            || private.gid() != original.open.info.gid()
            || metadata::attributes(&self.file, &private)? != original.attributes
        {
            return Err(io::Error::other(
                "Globe can’t preserve this file’s ownership or attributes.",
            ));
        }
        self.file.write_all(bytes.as_bytes())?;
        self.file
            .set_permissions(Permissions::from_mode(original.open.info.mode() & 0o777))?;
        self.file.sync_all()?;
        let staged = Source::read(self.parent, OsStr::new(&self.name))?;
        if !staged.open.same_inode(&private)
            || !original.open.same_permissions(&staged.open.info)
            || staged.attributes != original.attributes
            || staged.raw != bytes
        {
            return Err(io::Error::other("The new file changed during Save."));
        }
        // Linux won't execute a script while its writer is still open.
        self.file = staged.open.fd.try_clone()?;
        Ok(staged)
    }

    fn owns_name(&self) -> bool {
        let current = open_file(self.parent, OsStr::new(&self.name)).and_then(|f| f.metadata());
        let (Ok(current), Ok(ours)) = (current, self.file.metadata()) else {
            return false;
        };
        current.dev() == ours.dev() && current.ino() == ours.ino()
    }
}

impl Drop for Stage<'_> {
    fn drop(&mut self) {
        if !self.keep && self.owns_name() {
            let _ = unlinkat(self.parent, self.name.as_str(), AtFlags::empty());
        }
    }
}
