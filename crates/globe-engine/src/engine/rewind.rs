use super::{By, Heard, ThreadHandle, link, lock};
use crate::thread::{
    Thread,
    rewind::{Request, Restore, Review},
};
use globe_core::git::{Kept, Target, rewind};
use std::{collections::HashSet, path::Path};

#[cfg(test)]
mod tests;

const SHARED: &str =
    "Another thread or project shares this worktree. Its files must stay in place.";
const MISSING: &str = "A file checkpoint is missing or the worktree changed between replies.";

struct Checkpoints {
    target: Target,
    before: Kept,
    after: Kept,
}

impl Checkpoints {
    fn of(thread: &Thread, turn: usize) -> Result<Self, String> {
        let record = thread.record();
        let target = thread
            .target()
            .ok_or("File restore is only available in a private worktree.")?;
        if record.origin.is_some()
            || record.delegation().is_some()
            || record.side_chat().is_some()
            || thread.folder_gone()
        {
            return Err(SHARED.into());
        }
        let mut first = None;
        let mut previous = None;
        for index in turn..record.turn_count() {
            let source = record.sources.get(&index).ok_or(MISSING)?;
            if source.external_author.is_some() {
                return Err(SHARED.into());
            }
            let (before, after) = source.checkpoints().ok_or(MISSING)?;
            if previous.is_some_and(|after| after != before) {
                return Err(MISSING.into());
            }
            first.get_or_insert(before);
            previous = Some(after);
        }
        Ok(Self {
            target,
            before: first.ok_or(MISSING)?.clone(),
            after: previous.ok_or(MISSING)?.clone(),
        })
    }
}

impl ThreadHandle {
    pub(super) fn private_worktree(&self, target: &Target) -> Result<(), String> {
        let root = target.root.canonicalize().map_err(|e| e.to_string())?;
        let archive = self.engine.archive().ok_or(SHARED)?;
        let managed = archive
            .root()
            .canonicalize()
            .map_err(|e| e.to_string())?
            .join("worktrees")
            .join(self.id());
        if root != managed {
            return Err(SHARED.into());
        }
        // Never acquire a thread lock while looking at the engine's lists.
        let (others, mut folders) = {
            let lists = lock(&self.engine.0.lists);
            if lists.closed
                || !lists.loaded.contains(&target.project)
                || lists.damaged.contains(&target.project)
                || lists.side_chats.contains_key(self.id())
            {
                return Err(SHARED.into());
            }
            let others = lists
                .threads
                .values()
                .filter(|slot| slot.id != self.id())
                .cloned()
                .collect::<Vec<_>>();
            let roots = lists
                .spaces
                .iter()
                .map(|space| space.root.clone())
                .collect::<HashSet<_>>();
            (others, roots)
        };
        for slot in others {
            let other = lock(&slot.inner);
            let target = other.thread.target();
            folders.insert(
                target.map_or_else(|| other.thread.working_directory(), |target| target.root),
            );
        }
        let overlaps = |folder: &Path| folder.starts_with(&root) || root.starts_with(folder);
        if folders
            .iter()
            .any(|path| overlaps(path) || path.canonicalize().is_ok_and(|path| overlaps(&path)))
        {
            return Err(SHARED.into());
        }
        Ok(())
    }

    pub fn review_rewind_files(&self, review: &Review) -> Result<Restore, String> {
        let mut request = review.keep_files();
        let files = self.read(|thread| {
            if !review.current(thread) {
                return Err("The conversation changed. Review it again.".to_owned());
            }
            Checkpoints::of(thread, request.turn())
        })?;
        self.private_worktree(&files.target)?;
        let plan = rewind::review(&files.target, &files.before, &files.after)?;
        request.files = Some(plan.receipt);
        Ok(Restore {
            paths: plan.paths,
            request,
        })
    }

    /// Run off the UI thread. The original transcript remains visible until
    /// the archive confirms the replacement.
    pub fn rewind(&self, request: Request) -> Result<(), String> {
        let _children = lock(&self.slot.starting_child);
        if self.engine.0.linked.is_some() {
            return self.request_save(link::Save::Rewind(Box::new(request)));
        }
        let _keeping = lock(&self.slot.keeping);
        let (archive, edited, files) = self.act(By::Desk, |inner| {
            if inner.closed {
                return Err("This thread is no longer open.".to_owned());
            }
            let archive = inner
                .thread
                .archive()
                .filter(|a| a.writable_root().is_some())
                .ok_or("This thread has no writable archive.")?
                .clone();
            let files = request
                .files
                .map(|receipt| {
                    Checkpoints::of(&inner.thread, request.turn()).map(|files| (files, receipt))
                })
                .transpose()?;
            let edited = inner.thread.reserve_rewind(&request)?;
            Ok((archive, edited, files))
        })?;
        let persist = || {
            let original = {
                let inner = self.lock();
                let current = inner.thread.record();
                if inner.closed
                    || current.draft != edited.draft
                    || current.draft_pictures != edited.draft_pictures
                    || current.session.event_count().saturating_add(1)
                        != edited.session.event_count()
                {
                    return Err(
                        "The conversation or draft changed. Review the prompt again.".into(),
                    );
                }
                current.clone()
            };
            let save = |record: &crate::history::Record| {
                archive
                    .save(record, vec![])
                    .recv_blocking()
                    .unwrap_or_else(|_| Err("The archive closed before the edit was saved.".into()))
            };
            if let Err(error) = save(&edited) {
                // The transcript and its metadata are separate atomic files.
                // A failed metadata write can follow a successful replacement.
                if save(&original).is_err() {
                    return Err(format!(
                        "{error} The full conversation remains open. Fix the storage error before closing this thread."
                    ));
                }
                return Err(error);
            }
            Ok(())
        };
        let result = match files {
            Some((files, receipt)) => self.private_worktree(&files.target).and_then(|()| {
                rewind::restore(
                    &files.target,
                    &files.before,
                    &files.after,
                    &receipt,
                    || self.private_worktree(&files.target),
                    persist,
                )
            }),
            None => persist(),
        };
        self.act(By::Desk, |inner| {
            if result.is_ok() {
                if let Some(link) = &mut inner.link {
                    link.edited = true;
                }
                inner.news.heard = Heard::More;
            }
            inner.thread.finish_rewind(result.is_ok().then_some(edited));
        });
        result
    }
}
