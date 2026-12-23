//! Every file Globe saves goes through here. Threads and settings hold
//! conversations and tokens, so only their owner can read them. `clippy.toml`
//! rejects the standard library's ways to create a file, which let everyone.
use std::{
    fs,
    io::{self, BufWriter, Write},
    path::Path,
};
use tempfile::NamedTempFile;

/// Writes a complete, private file without a name in `directory`. Persist it over
/// the previous version, which stays intact if writing fails or Globe crashes.
pub(crate) fn prepare(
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
