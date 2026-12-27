//! Where a window and its host meet, and the checks on who is there.

use std::{
    fs::{self, DirBuilder, Permissions},
    io,
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, PermissionsExt},
        net::UnixStream,
    },
    path::{Path, PathBuf},
};
use uuid::Uuid;

/// The longest path a Unix socket takes: macOS has 104 bytes with the last zero.
const LONGEST: usize = 103;
/// Lets the owner of a folder, and no one else, list and enter it.
pub(crate) const OWNER_ONLY: u32 = 0o700;

/// The socket of this data folder, which must exist, in a folder that only the
/// owner can enter. A folder too deep for a socket gets one under `/tmp`, at a
/// path that any process can work out from the folder alone.
pub fn socket_path(data: &Path) -> io::Result<PathBuf> {
    let data = data.canonicalize()?;
    let near = data.join("host").join("globe.sock");
    if near.as_os_str().len() <= LONGEST {
        private(&data.join("host"))?;
        return Ok(near);
    }
    let folder = PathBuf::from(format!("/tmp/globe-{}", user()));
    private(&folder)?;
    let name = Uuid::new_v5(&Uuid::NAMESPACE_URL, data.as_os_str().as_encoded_bytes());
    Ok(folder.join(format!("{}.sock", name.simple())))
}

/// Makes `folder` one that only this user can enter. Anybody can make a name in
/// `/tmp` first, so a link or another user's folder is refused.
pub(crate) fn private(folder: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(OWNER_ONLY).create(folder) {
        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => return Err(error),
        _ => {}
    }
    let found = fs::symlink_metadata(folder)?;
    if !found.is_dir() || found.uid() != user() {
        return Err(io::Error::other(
            "The folder for Globe’s socket belongs to someone else.",
        ));
    }
    fs::set_permissions(folder, Permissions::from_mode(OWNER_ONLY))
}

fn user() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Refuses a peer of another user. The socket's mode is the first guard.
pub(crate) fn same_user(stream: &UnixStream) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    let peer = rustix::net::sockopt::socket_peercred(stream)?.uid.as_raw();
    #[cfg(not(target_os = "linux"))]
    let peer = nix::unistd::getpeereid(stream)?.0.as_raw();
    if peer == user() {
        return Ok(());
    }
    Err(io::Error::other("Another user is on Globe’s socket."))
}

/// Connects to the host of this data folder, if one answers there.
pub fn connect(data: &Path) -> io::Result<UnixStream> {
    let stream = UnixStream::connect(socket_path(data)?)?;
    same_user(&stream)?;
    Ok(stream)
}
