//! A review of a thread on another computer. That computer names the files and
//! sends each diff, so all of it is text that could be made to deceive.
use super::*;
use globe_core::readable::visible;
use globe_engine::engine::changes::{
    Answer, ChangeDiff, ChangeList, ChangedFile, Error, ErrorCode,
};

const LOADING: &str = "Loading…";

impl Review {
    /// Reads what `job` wants. For a file, the row shows that it was chosen
    /// before the answer is here.
    pub(super) fn ask(
        &mut self,
        thread: ThreadHandle,
        computer: SharedString,
        job: &Job,
    ) -> impl Future<Output = Result<Snapshot, String>> + Send + use<> {
        let old = self.snapshot.as_ref().and_then(|snapshot| {
            let Files::There(list) = &snapshot.files else {
                return None;
            };
            list.files.get(snapshot.index).cloned()
        });
        let chosen = match job {
            Job::Select(Files::There(list), index) => Some((list.clone(), *index)),
            _ => None,
        };
        if let Some((list, index)) = &chosen {
            let mut patch = Patch::new(String::new());
            patch.note = Some(LOADING);
            self.lines.reset(0);
            self.snapshot = Some(Snapshot::there(list.clone(), *index, Ok(patch)));
        }
        async move {
            let (list, index) = match chosen {
                Some(chosen) => chosen,
                None => {
                    let list = answer(thread.list_changes()).await.map_err(|why| {
                        let gone = format!("{computer} no longer has this thread.");
                        says(why, &computer, gone)
                    })?;
                    let index = old.and_then(|old| find(&list.files, &old)).unwrap_or(0);
                    (Arc::new(list), index)
                }
            };
            let patch = match list.files.get(index) {
                Some(file) => match answer(thread.read_change(file.id.clone())).await {
                    Ok(diff) => Ok(Patch::there(&diff)),
                    Err(why) => {
                        let gone = "This change is gone, or it is another one by now. Refresh to see the new list.";
                        Err(says(why, &computer, gone.into()))
                    }
                },
                None => Ok(Patch::new(String::new())),
            };
            Ok(Snapshot::there(list, index, patch))
        }
    }

    /// The computer comes and goes, and can come back with another Globe. What
    /// was read stays, and what is missing is asked for again.
    pub(super) fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Source::There(_, computer) = &self.source else {
            return;
        };
        let read = self.snapshot.as_ref().is_some_and(|s| s.patch.is_ok());
        let missing = !read || matches!(self.notice, Some(Err(_)));
        if missing && matches!(self.phase, Phase::Ready) && computer.read(cx).is_reached() {
            self.start(Job::Refresh, window, cx);
        }
        cx.notify();
    }
}

impl Snapshot {
    /// Whether to keep it when no newer one comes. Without a connection it is
    /// all there is to read. A checkout here is there to be changed, so what
    /// shows of it has to be true.
    pub(super) fn stays(&self) -> bool {
        let loading = |patch: &Patch| patch.note == Some(LOADING);
        matches!(self.files, Files::There(_)) && !self.patch.as_ref().is_ok_and(loading)
    }

    fn there(list: Arc<ChangeList>, index: usize, patch: Result<Patch, String>) -> Self {
        Self {
            files: Files::There(list),
            staged: false,
            index,
            patch,
        }
    }
}

impl Patch {
    fn there(diff: &ChangeDiff) -> Self {
        if diff.binary {
            let mut patch = Self::new(String::new());
            patch.note = Some("This is a binary file. It has no text to show.");
            return patch;
        }
        let mut patch = Self::new(visible(&diff.diff).into_owned());
        if diff.cut {
            patch.note = Some("This is only the first part. The rest is too long to show here.");
        }
        patch
    }
}

/// The same change in a new list, or another one of the same file.
fn find(files: &[ChangedFile], old: &ChangedFile) -> Option<usize> {
    let same = files.iter().position(|file| file.id == old.id);
    same.or_else(|| files.iter().position(|file| file.path == old.path))
}

/// Without an answer, the engine has ended because the computer was removed.
async fn answer<T>(answer: Answer<T>) -> Result<T, Option<Error>> {
    answer.recv().await.map_err(|_| None)?.map_err(Some)
}

fn says(why: Option<Error>, computer: &str, gone: String) -> String {
    let Some(why) = why else {
        return format!("{computer} can’t be reached.");
    };
    match why.code {
        ErrorCode::NotFound => gone,
        ErrorCode::Busy => {
            format!("{computer} is busy with other changes. Try again in a moment.")
        }
        ErrorCode::UnknownOperation => {
            format!("Globe on {computer} is too old to show changes. Update it there.")
        }
        _ => visible(&why.message).into_owned(),
    }
}
