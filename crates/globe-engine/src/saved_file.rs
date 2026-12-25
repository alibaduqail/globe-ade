//! Every file Globe saves goes through here. Threads and settings hold
//! conversations and tokens, so only their owner can read them. `clippy.toml`
//! rejects the standard library's ways to create a file, which let everyone.
use std::{
    fs,
    io::{self, BufWriter, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
use tempfile::NamedTempFile;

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
