use super::{Body, Review, patch::Row};
use crate::{files::preview, live::OpenFile};
use globe_core::{
    git::{self, Area, Change, Workspace},
    readable::visible,
};
use gpui::{AppContext, Context, EventEmitter};
use std::path::{Path, PathBuf};

pub(crate) struct OpenWorking {
    pub workspace: Workspace,
    pub file: OpenFile,
    revision: usize,
}

impl EventEmitter<OpenWorking> for Review {}

impl OpenWorking {
    pub(crate) fn current(&self, review: &Review) -> bool {
        self.revision == review.revision
            && self.workspace == review.place
            && review.working_file() == Some(&self.file)
    }
}

// Git names files from the checkout root. Files starts in the thread's folder.
#[expect(
    clippy::disallowed_methods,
    reason = "both callers run in the background"
)]
fn relative(workspace: &Workspace, folder: &Path, path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    if visible(text) != text
        || text.contains(['\n', '\t'])
        || text
            .split('/')
            .any(|part| matches!(part, "" | "." | "..") || part.eq_ignore_ascii_case(".git"))
    {
        return None;
    }
    let prefix = folder.strip_prefix(git::checkout_root(folder)?).ok()?;
    if let Workspace::Worktree(target) = workspace
        && prefix != target.tree.subdir
    {
        return None;
    }
    let path = path.strip_prefix(prefix).ok()?;
    preview::open_relative(folder, path).ok()?;
    Some(path.to_owned())
}

pub(super) fn file(workspace: &Workspace, change: &Change, body: &Body) -> Option<OpenFile> {
    if change.kind == 'D' {
        return None;
    }
    let path = relative(workspace, &workspace.path(), &change.path)?;
    let line = match (change.area, body) {
        (Area::Working, Body::Patch(patch)) => patch.rows.iter().find_map(|row| match row {
            Row::Line(line) if line.old.is_none() => line.new.map(|n| n as usize),
            _ => None,
        }),
        _ => None,
    };
    Some(OpenFile { path, line })
}

impl Review {
    pub(super) fn can_open_working(&self) -> bool {
        !matches!(self.place, Workspace::Repository(_))
            || self.thread.as_ref().is_some_and(|thread| {
                thread
                    .read(|t| t.workspace())
                    .is_some_and(|w| self.place.path().starts_with(w.path()))
            })
    }

    pub(super) fn working_file(&self) -> Option<&OpenFile> {
        if self.waiting().is_some() || !self.can_open_working() {
            return None;
        }
        self.snapshot.as_ref()?.working.as_ref()
    }

    pub(super) fn open_working(&mut self, cx: &mut Context<Self>) {
        let Some(file) = self.working_file().cloned() else {
            return;
        };
        let Some(change) = self.snapshot.as_ref().and_then(|s| s.file()) else {
            return;
        };
        let path = change.path.clone();
        let event = OpenWorking {
            workspace: self.place.clone(),
            file,
            revision: self.revision,
        };
        if self.finder.take().is_some() {
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            let (event, valid) = cx
                .background_spawn(async move {
                    let valid = event.workspace.check().is_ok_and(|folder| {
                        relative(&event.workspace, &folder.into_path(), &path).as_ref()
                            == Some(&event.file.path)
                    });
                    (event, valid)
                })
                .await;
            let _ = this.update(cx, |review, cx| {
                if !event.current(review) {
                    return;
                }
                if valid {
                    cx.emit(event);
                } else if let Some(snapshot) = &mut review.snapshot {
                    snapshot.working = None;
                    review.notice = Some(Err(
                        "The workspace file is no longer available. Refresh Changes.".into(),
                    ));
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
