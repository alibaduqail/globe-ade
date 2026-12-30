//! What a thread's agent changed, for another device to read. A thread and a
//! change have names here and never a path, so nobody can ask for a file that
//! Git doesn't list. `git::guarded` keeps the repository from running anything.

use crate::engine::ThreadHandle;
use async_channel::Receiver;
use globe_core::git::{self, Change, Target};
use globe_protocol::limits::{CHANGED_FILES, DIFF_BYTES, ERROR_CHARS, GIT_JOBS, GIT_LIMIT};
pub use globe_protocol::{
    Area, ChangeDiff, ChangeId, ChangeKind, ChangeList, ChangedFile, Error, ErrorCode,
};
use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};
use uuid::Uuid;

/// Brings one answer. It closes without one only if Globe ends first.
pub type Answer<T> = Receiver<Result<T, Error>>;

/// How many answers this engine makes right now.
#[derive(Clone, Default)]
pub(in crate::engine) struct Jobs(Arc<AtomicUsize>);

/// The place of one of them. Dropping it makes room.
struct Place(Jobs);

impl Jobs {
    fn enter(&self) -> Option<Place> {
        let place = Place(self.clone());
        (self.0.fetch_add(1, Ordering::Relaxed) < GIT_JOBS).then_some(place)
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        (self.0).0.fetch_sub(1, Ordering::Relaxed);
    }
}

fn failed(why: &str) -> Error {
    Error {
        code: ErrorCode::Failed,
        message: why.chars().take(ERROR_CHARS).collect(),
    }
}

/// An answer that is there already.
fn refused<T>(error: Error) -> Answer<T> {
    let (to, answer) = async_channel::bounded(1);
    let _ = to.try_send(Err(error));
    answer
}

impl ThreadHandle {
    /// Which files the agent changed in the thread's worktree. Returns at once.
    pub fn list_changes(&self) -> Answer<ChangeList> {
        self.read_git(|target| list(target).map(Some))
    }

    /// The diff of one file of that list. Returns at once too.
    pub fn read_change(&self, change: ChangeId) -> Answer<ChangeDiff> {
        self.read_git(move |target| read(target, &change))
    }

    /// Runs `job` on a thread of its own. Without a result, what it was to read
    /// is gone.
    fn read_git<T: Send + 'static>(
        &self,
        job: impl FnOnce(&Target) -> Result<Option<T>, String> + Send + 'static,
    ) -> Answer<T> {
        // A window has only a copy. Only the owner can choose a checkout.
        if self.engine.0.linked.is_some() {
            return refused(ErrorCode::Busy.into());
        }
        let Some((target, own)) = self
            .read_open(|thread| {
                let record = thread.record();
                record
                    .available_to_phone()
                    .then(|| (thread.target(), record.worktree().is_some()))
            })
            .flatten()
        else {
            return refused(ErrorCode::NotFound.into());
        };
        let Some(target) = target else {
            return refused(failed(match own {
                true => "Globe can't find this thread's worktree.",
                false => {
                    "This thread works in the project's own folder. Changes there are only available on its computer."
                }
            }));
        };
        let Some(place) = self.engine.0.jobs.enter() else {
            return refused(ErrorCode::Busy.into());
        };
        let (to, answer) = async_channel::bounded(1);
        // If no thread starts, the channel closes.
        let _ = thread::Builder::new()
            .name("globe-changes".into())
            .spawn(move || {
                let read = git::guarded(GIT_LIMIT, || job(&target));
                drop(place);
                let _ = to.try_send(match read {
                    Ok(found) => found.ok_or(ErrorCode::NotFound.into()),
                    // Git errors can name an absolute path on the host.
                    Err(_) => Err(failed(
                        "Globe couldn't read these changes. Check the worktree on the computer.",
                    )),
                });
            });
        answer
    }
}

fn list(target: &Target) -> Result<ChangeList, String> {
    let mut files = git::changes(target)?.files;
    let total = files.len() as u64;
    files.truncate(CHANGED_FILES);
    let files = files.iter().filter_map(|change| {
        Some(ChangedFile {
            id: name(change)?,
            path: shown(&change.path),
            from: change.from.as_deref().map(shown),
            area: match change.area {
                git::Area::Working => Area::Working,
                git::Area::Staged => Area::Staged,
                git::Area::Committed => Area::Committed,
                // Only the window here looks back.
                git::Area::Since => return None,
            },
            kind: match change.kind {
                '?' | 'A' => ChangeKind::Added,
                'D' => ChangeKind::Deleted,
                'R' => ChangeKind::Renamed,
                'T' => ChangeKind::TypeChanged,
                'U' => ChangeKind::Conflicted,
                _ => ChangeKind::Modified,
            },
            added: change.lines.map(|lines| lines.added as u64),
            removed: change.lines.map(|lines| lines.removed as u64),
            binary: change.binary,
        })
    });
    Ok(ChangeList {
        files: files.collect(),
        total,
    })
}

/// Looks the change up in a new list, so that an old name finds nothing once
/// the file is as it was.
fn read(target: &Target, wanted: &ChangeId) -> Result<Option<ChangeDiff>, String> {
    let files = git::changes(target)?.files;
    let found = files
        .iter()
        .find(|file| name(file).as_ref() == Some(wanted));
    let Some(change) = found else {
        return Ok(None);
    };
    let shown = git::preview(target, change, DIFF_BYTES)?;
    Ok(Some(ChangeDiff {
        diff: shown.text,
        cut: shown.cut,
        binary: shown.binary,
    }))
}

/// Made of what the change is, so that nothing has to be kept for a device.
fn name(change: &Change) -> Option<ChangeId> {
    named(change.area, change.kind, &change.path)
}

fn named(area: git::Area, kind: char, path: &Path) -> Option<ChangeId> {
    let mut what = format!("{area:?} {kind} ").into_bytes();
    what.extend(path.as_os_str().as_encoded_bytes());
    let id = Uuid::new_v5(&Uuid::NAMESPACE_OID, &what).to_string();
    ChangeId::try_from(id).ok()
}

/// A path as text. It can have any bytes, but it can't end its line or turn the
/// text around it.
fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    let safe = |c: char| match c.is_control() || globe_client::tricky(c) {
        true => char::REPLACEMENT_CHARACTER,
        false => c,
    };
    text.chars().map(safe).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    #[test]
    fn a_path_can_have_any_bytes() {
        let path = Path::new(OsStr::from_bytes(b"src/a\nb\xff\x1b[2J.rs"));
        assert_eq!(shown(path), "src/a\u{fffd}b\u{fffd}\u{fffd}[2J.rs");
        assert_eq!(shown(Path::new("x\u{202e}sr.exe")), "x\u{fffd}sr.exe");
        assert_eq!(shown(Path::new("Größe 🌍.md")), "Größe 🌍.md");
        let named = |path| named(git::Area::Working, 'M', Path::new(OsStr::from_bytes(path)));
        // Two that look the same are still two.
        assert_ne!(named(b"\xfe"), named(b"\xff"));
    }

    #[test]
    fn only_so_many_answers_are_made_at_once() {
        let jobs = Jobs::default();
        let places: Vec<_> = (0..GIT_JOBS).map(|_| jobs.enter()).collect();
        assert!(places.iter().all(Option::is_some));
        assert!(jobs.enter().is_none() && jobs.enter().is_none());
        drop(places);
        assert!(jobs.enter().is_some());
    }
}
