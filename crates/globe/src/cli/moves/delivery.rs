//! SSH carries exactly one reviewed package. The remote command can only add
//! to its own inbox. It cannot choose a checkout, import, or start an agent.
use super::{Destination, LIMIT, Package, UNREADABLE, line, read, size, write};
use crate::{
    cli::ssh::{protocol::readable, target::session},
    spaces::Settings,
};
use globe_core::{
    policy::{self, Capability},
    process::{self, Leftovers, Limit},
};
use std::{
    fmt::Write as _,
    fs,
    io::{self, IsTerminal, Seek},
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

const FAILED: &str =
    "Could not use the private Globe inbox. Check your profile and its permissions.";
const TIMEOUT: Duration = Duration::from_secs(120);
const EXT: &str = ".globe-move";

pub(super) fn permitted() -> Result<(), String> {
    let policy = policy::current();
    policy.require(Capability::Remote)?;
    policy.require(Capability::LinkedEnvironments)
}

pub(super) fn check_id(id: &str) -> Result<(), String> {
    if id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err("Use the full 64-character fingerprint from globe move inbox.".into())
    }
}

/// A package that waits in the inbox under its fingerprint.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Arrived {
    pub id: String,
    pub bytes: u64,
}

/// The Globe profile that the desktop uses too.
pub(super) fn home() -> Result<PathBuf, String> {
    let mut home = Settings::path().ok_or(FAILED)?;
    home.pop();
    Ok(home)
}

fn folder(home: &Path) -> Result<PathBuf, String> {
    let inbox = home.join("Incoming");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&inbox)
        .map_err(|_| FAILED)?;
    for path in [home, inbox.as_path()] {
        let meta = path.symlink_metadata().map_err(|_| FAILED)?;
        if !meta.is_dir()
            || meta.uid() != rustix::process::getuid().as_raw()
            || meta.mode() & 0o022 != 0
            || (path == inbox.as_path() && meta.mode() & 0o077 != 0)
        {
            return Err(FAILED.into());
        }
    }
    Ok(inbox)
}

fn ids(folder: &Path) -> Result<Vec<String>, String> {
    let mut ids = Vec::new();
    for entry in fs::read_dir(folder).map_err(|_| FAILED)? {
        let entry = entry.map_err(|_| FAILED)?;
        let name = entry.file_name();
        if let Some(id) = name.to_str().and_then(|name| name.strip_suffix(EXT))
            && check_id(id).is_ok()
            && entry.file_type().is_ok_and(|t| t.is_file())
        {
            ids.push(id.to_owned());
        }
    }
    ids.sort();
    Ok(ids)
}

fn checked(folder: &Path, id: &str) -> Result<Package, String> {
    check_id(id)?;
    let path = folder.join(format!("{id}{EXT}"));
    let info = path.symlink_metadata().map_err(|_| FAILED)?;
    if info.mode() & 0o077 != 0
        || info.nlink() != 1
        || info.uid() != rustix::process::getuid().as_raw()
    {
        return Err(FAILED.into());
    }
    let package = read(&path)?;
    if package.fingerprint()? != id {
        return Err("The received file changed. Ask the sender for another copy.".into());
    }
    Ok(package)
}

pub(super) fn load(home: &Path, id: &str) -> Result<Package, String> {
    checked(&folder(home)?, id)
}

/// Names and sizes only. Each package is read and checked when it is reviewed.
pub(super) fn received(home: &Path) -> Result<(PathBuf, Vec<Arrived>), String> {
    let folder = folder(home)?;
    let mut arrived = Vec::new();
    for id in ids(&folder)? {
        let path = folder.join(format!("{id}{EXT}"));
        let bytes = path.symlink_metadata().map_err(|_| FAILED)?.len();
        arrived.push(Arrived { id, bytes });
    }
    Ok((folder, arrived))
}

pub(super) fn list() -> Result<String, String> {
    let (folder, arrived) = received(&home()?)?;
    if arrived.is_empty() {
        return Ok("There are no received conversations.".into());
    }
    let mut text = format!("Received files in {}\n", line(&folder.to_string_lossy()));
    for Arrived { id, bytes } in arrived {
        let _ = writeln!(text, "{id}  {}", size(bytes as usize));
    }
    text.push_str(
        "\nReview one with globe move accept FINGERPRINT --project ID|PATH\nFor a project that isn't here yet, use --clone URL --into FOLDER instead of --project.",
    );
    Ok(text)
}

pub(super) fn store(folder: &Path, bytes: &[u8]) -> Result<String, String> {
    if bytes.len() > LIMIT {
        return Err(UNREADABLE.into());
    }
    let package: Package = serde_json::from_slice(bytes).map_err(|_| UNREADABLE)?;
    package.validate(&package.source)?;
    let id = package.fingerprint()?;
    let output = folder.join(format!("{id}{EXT}"));
    let lock = fs::File::open(folder).map_err(|_| FAILED)?;
    lock.try_lock().map_err(|_| "The inbox is busy.")?;
    if output.symlink_metadata().is_ok() {
        checked(folder, &id)?;
        return Ok(id);
    }
    if ids(folder)?.len() >= 16 {
        return Err("The inbox is full. Remove a received file first.".into());
    }
    write(&output, &package)?;
    lock.sync_all().map_err(|_| FAILED)?;
    Ok(id)
}

pub(super) fn receive() -> Result<String, String> {
    permitted()?;
    let input = io::stdin();
    if input.is_terminal() || io::stdout().is_terminal() {
        return Err(UNREADABLE.into());
    }
    let mut bytes = Vec::new();
    let mut buffer = [0; 16 * 1024];
    let deadline = Instant::now() + TIMEOUT;
    while bytes.len() <= LIMIT {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .ok_or(UNREADABLE)?;
        if !readable(&input, remaining).map_err(|_| UNREADABLE)? {
            break;
        }
        let n = rustix::io::retry_on_intr(|| rustix::io::read(&input, &mut buffer))
            .map_err(|_| UNREADABLE)?;
        if n == 0 {
            return store(&folder(&home()?)?, &bytes);
        }
        bytes.extend_from_slice(&buffer[..n]);
    }
    Err(UNREADABLE.into())
}

pub(super) fn deliver(
    program: &Path,
    destination: &Destination,
    package: &Package,
) -> Result<String, String> {
    permitted()?;
    let id = package.fingerprint()?;
    // File-backed stdin avoids a writer thread and a pipe deadlock. The file
    // has no directory entry and disappears when the child closes its handle.
    let mut input = tempfile::tempfile().map_err(|_| FAILED)?;
    serde_json::to_writer(&mut input, package).map_err(|_| FAILED)?;
    input.rewind().map_err(|_| FAILED)?;
    let mut command = session(program, destination, None);
    command
        .arg("exec globe --ssh-receive-move")
        .stdin(input)
        .stdout(Stdio::piped());
    let result = process::capture(
        &mut command,
        TIMEOUT,
        Limit::Complete(160),
        Leftovers::Stop,
        |_| false,
    );
    if !result
        .is_ok_and(|r| r.status.success() && r.stdout == format!("received {id}\n").as_bytes())
    {
        return Err(format!(
            "No receipt from {}. Check globe move inbox there for {id} before retrying. Use a known SSH host, key-based sign-in and a compatible globe on its PATH.",
            destination.label()
        ));
    }
    Ok(format!(
        "Received in the private inbox on {}\nFingerprint  {id}\n\nOn that computer, open Move conversation in Globe and review it under Received, or run\n  globe move accept {id} --project ID|PATH\nNo files in the project or conversations have changed.",
        destination.label()
    ))
}
