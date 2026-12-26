//! What builds before the log wrote: `threads/v1/<project key>/<thread id>.json`,
//! with the whole transcript in it. Nothing here changes those files, so an
//! earlier build still finds them as it left them.
use super::{check, read as read_file, settle};
use crate::{
    history::{Record, Source, millis},
    models::Model,
};
use globe_core::session::Session;
use serde::Deserialize;
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// The part that [`Record`] doesn't read. They can't be read as one, because
/// `#[serde(flatten)]` rejects maps with numbers for keys, such as the sources.
#[derive(Deserialize)]
struct Transcript {
    session: Session,
}

pub(super) fn path(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("{id}.json"))
}

pub(super) fn modified(path: &Path) -> io::Result<u64> {
    Ok(millis(fs::symlink_metadata(path)?.modified()?))
}

/// What is in a folder of threads. One that isn't there is empty.
pub(super) fn entries(directory: &Path) -> Result<Vec<PathBuf>, String> {
    let failed = |error| format!("Couldn’t open {}: {error}", directory.display());
    match fs::read_dir(directory) {
        Ok(entries) => entries
            .map(|entry| entry.map(|entry| entry.path()).map_err(failed))
            .collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(failed(error)),
    }
}

/// Whether an earlier build has written the thread since it was copied, and
/// since this build last did.
pub(super) fn newer(path: &Path, copied: &Record, folder: &Path) -> bool {
    let Ok(written) = modified(path) else {
        return false;
    };
    copied.copied_ms != Some(written)
        && modified(&folder.join(super::META)).is_ok_and(|ours| written > ours)
}

/// When the file was written that this folder is a copy of.
pub(super) fn copied(folder: &Path) -> Option<u64> {
    #[derive(Deserialize)]
    struct Copied {
        copied_ms: Option<u64>,
    }
    let bytes = read_file(&folder.join(super::META)).ok()?;
    serde_json::from_slice::<Copied>(&bytes).ok()?.copied_ms
}

pub(super) fn read(path: &Path, project: &Path) -> io::Result<Record> {
    let bytes = read_file(path)?;
    let mut record: Record = serde_json::from_slice(&bytes)?;
    check(
        &record,
        project,
        path.file_stem().and_then(|id| id.to_str()),
    )?;
    record.session = serde_json::from_slice::<Transcript>(&bytes)?.session;
    // Files from before model selection contain Claude sessions only.
    if record.sources.is_empty() && !record.session.turns().is_empty() {
        record.model.get_or_insert_with(Model::default);
        if let Some(info) = record.session.info() {
            record.sources.insert(
                record.session.turns().len() - 1,
                Source {
                    model: Model::default(),
                    session: Some(info.id.clone()),
                    resolved: info.model.clone(),
                    ..Source::default()
                },
            );
        }
    }
    record.settle_archived();
    record.queue.release(&record.deliveries);
    settle(&mut record.session);
    let written = modified(path)?;
    record.copied_ms = Some(written);
    if record.updated_ms == 0 {
        record.updated_ms = written;
    }
    Ok(record)
}
