use std::{
    fs::{File, Metadata},
    io,
};

/// Refuse metadata we cannot carry across an exchange. This includes Linux
/// POSIX ACLs. macOS assigns provenance itself, so compare it on the new file.
pub(super) fn attributes(file: &File, _info: &Metadata) -> io::Result<Vec<u8>> {
    let mut names = [0; 256];
    let count = rustix::fs::flistxattr(file, &mut names)?;
    #[cfg(target_os = "macos")]
    {
        check_acl(_info)?;
        if &names[..count] == b"com.apple.provenance\0" {
            let mut provenance = [0; 256];
            let n = rustix::fs::fgetxattr(file, "com.apple.provenance", &mut provenance)?;
            return Ok(provenance[..n].to_vec());
        }
    }
    if count != 0 {
        return Err(io::Error::other(
            "This file has extended attributes Globe can’t preserve.",
        ));
    }
    Ok(Vec::new())
}

#[cfg(target_os = "macos")]
fn check_acl(info: &Metadata) -> io::Result<()> {
    use crate::process::{Leftovers, Limit, capture};
    use std::{
        os::{macos::fs::MetadataExt, unix::fs::MetadataExt as _},
        process::{Command, Stdio},
        time::Duration,
    };

    if info.st_flags() != 0 {
        return Err(io::Error::other(
            "This file has special flags Globe can’t preserve.",
        ));
    }
    // Darwin doesn't list ACLs as xattrs. Ask about the pinned inode, since
    // /dev/fd entries hide ACLs and a workspace path can change underneath us.
    let path = format!("/.vol/{}/{}", info.dev(), info.ino());
    let mut ls = Command::new("/bin/ls");
    ls.env_clear()
        .env("LC_ALL", "C")
        .args(["-ledin", &path])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = capture(
        &mut ls,
        Duration::from_secs(2),
        Limit::Complete(4096),
        Leftovers::Stop,
        |_| false,
    )?;
    let listing = std::str::from_utf8(&output.stdout).unwrap_or("");
    if !output.status.success()
        || !output.stderr.is_empty()
        || listing.lines().count() != 1
        || listing.split_whitespace().next() != Some(&info.ino().to_string())
    {
        return Err(io::Error::other(
            "Globe can’t verify that this file has no extra access rules.",
        ));
    }
    Ok(())
}
