use super::releases::Archive;
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};

pub(super) const CANCELLED: &str = "Download cancelled.";
const INVALID: &str = "The archive does not match GitHub’s published size and SHA-256 digest. The download was discarded.";
const WRITE: &str = "Globe could not save the archive. Check space and permissions in Downloads.";

pub(super) fn save(
    archive: &Archive,
    folder: &Path,
    cancel: &AtomicBool,
    fetch: impl FnOnce(&tempfile::NamedTempFile) -> Result<(), String>,
) -> Result<PathBuf, String> {
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    let path = folder.join(&archive.name);
    let file = tempfile::Builder::new()
        .prefix(".globe-")
        .tempfile_in(folder)
        .map_err(|_| WRITE)?;
    fetch(&file)?;
    let mut input = file.reopen().map_err(|_| WRITE)?;
    let mut buffer = [0; 64 * 1024];
    let mut hash = Sha256::new();
    let mut size = 0;
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        let n = input.read(&mut buffer).map_err(|_| WRITE)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > archive.size {
            return Err(INVALID.into());
        }
        hash.update(&buffer[..n]);
    }
    let digest: [u8; 32] = hash.finalize().into();
    if digest != archive.digest || size != archive.size {
        return Err(INVALID.into());
    }
    file.as_file().sync_all().map_err(|_| WRITE)?;
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    file.persist_noclobber(&path).map_err(|error| {
        if error.error.kind() == io::ErrorKind::AlreadyExists {
            "An item with that name is already in Downloads. Move it before trying again."
        } else {
            WRITE
        }
    })?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, io::Write};

    fn archive() -> Archive {
        Archive {
            id: 375,
            name: "globe-0.4.0-macos-arm64.zip".into(),
            size: 3,
            digest: [
                0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40, 0xde, 0x5d, 0xae,
                0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17, 0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61,
                0xf2, 0x00, 0x15, 0xad,
            ],
        }
    }

    #[test]
    fn cancelled_and_interrupted_transfers_leave_no_file() {
        let folder = tempfile::tempdir().expect("library");
        let cancel = AtomicBool::new(false);
        let result = save(&archive(), folder.path(), &cancel, |file| {
            file.as_file().write_all(b"abc").expect("sample");
            cancel.store(true, Ordering::Relaxed);
            Ok(())
        });
        assert_eq!(result, Err(CANCELLED.to_owned()));
        cancel.store(false, Ordering::Relaxed);
        let broken = save(
            &archive(),
            folder.path(),
            &cancel,
            |_| Err("offline".into()),
        );
        assert!(broken.is_err());
        assert_eq!(fs::read_dir(folder.path()).expect("contents").count(), 0);
    }

    #[test]
    fn only_a_complete_download_matching_the_release_digest_becomes_visible() {
        let folder = tempfile::tempdir().expect("library");
        let download = |bytes: &[u8]| {
            save(&archive(), folder.path(), &AtomicBool::new(false), |file| {
                file.as_file().write_all(bytes).map_err(|e| e.to_string())
            })
        };
        assert!(download(b"abd").is_err());
        assert!(download(b"ab").is_err());
        assert!(download(b"abcd").is_err());
        assert_eq!(fs::read_dir(folder.path()).expect("contents").count(), 0);
        let path = download(b"abc").expect("verified file");
        assert_eq!(fs::read(&path).expect("archive"), b"abc");
        assert!(download(b"abc").is_err());
        assert_eq!(fs::read_dir(folder.path()).expect("contents").count(), 1);
    }
}
