use super::{Deletion, Engine, Space, io, lock};
use crate::{
    engine::{Inner, ListChange, Slot, space_id},
    history::Visibility,
};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::{Arc, MutexGuard},
};

const BUSY: &str = "Finish work and resolve drafts in this project before deleting it.";
const CHANGED: &str = "This project changed after review. Review it again.";

struct Inventory<'a> {
    count: usize,
    revision: [u8; 32],
    threads: Vec<MutexGuard<'a, Inner>>,
}

fn inspect(slots: &[Arc<Slot>]) -> Result<Inventory<'_>, String> {
    let mut threads = Vec::with_capacity(slots.len());
    let mut revision = Sha256::new();
    let mut count = 0;
    for slot in slots {
        let inner = slot.inner.try_lock().map_err(|_| BUSY)?;
        let thread = &inner.thread;
        let record = thread.record();
        if inner.closed
            || inner.reviewing
            || inner.saves_again
            || inner.theirs.is_some()
            || !inner.openers.is_empty()
            || inner
                .capture
                .as_ref()
                .is_some_and(|(_, task)| !task.is_finished())
            || thread.at_work()
            || thread.has_unsettled_work()
            || thread.held()
            || thread.save_error().is_some()
            || record.has_draft()
            || record.board_agent().is_some()
        {
            return Err(BUSY.into());
        }
        if !record.vacant() || record.visibility == Visibility::Archived {
            count += 1;
        }
        revision.update(
            serde_json::to_vec(&(
                &record.id,
                record.updated_ms,
                record.turn_count(),
                &record.title,
                record.visibility,
                record.pinned,
                &record.group,
            ))
            .map_err(|e| e.to_string())?,
        );
        threads.push(inner);
    }
    Ok(Inventory {
        count,
        revision: revision.finalize().into(),
        threads,
    })
}

impl Engine {
    fn project_slots(&self, root: &Path) -> Result<Vec<Arc<Slot>>, String> {
        let id = space_id(root);
        let profile = self
            .0
            .archive
            .as_ref()
            .and_then(|a| a.writable_root())
            .ok_or(CHANGED)?;
        if !self.service_ready(&id) || !root.is_absolute() || root.starts_with(profile) {
            return Err("Choose a fully loaded local project outside the Globe profile.".into());
        }
        let mut slots: Vec<_> = self.slots().into_iter().filter(|s| s.space == id).collect();
        slots.sort_unstable_by(|a, b| a.id.cmp(&b.id));
        Ok(slots)
    }

    pub(in crate::engine) fn review_deletion(
        &self,
        target: &Space,
    ) -> Result<(usize, [u8; 32]), String> {
        let slots = self.project_slots(&target.root)?;
        let id = target.id();
        let _schedules = self.guard_project_schedules(&id)?;
        let _workflows = self.guard_project_workflows(&id)?;
        let snapshot = inspect(&slots)?;
        Ok((snapshot.count, snapshot.revision))
    }

    pub(super) fn remove_reviewed(
        &self,
        request: &Deletion,
        profile: tempfile::NamedTempFile,
    ) -> io::Result<()> {
        let slots = self
            .project_slots(&request.root)
            .map_err(io::Error::other)?;
        let id = space_id(&request.root);
        let _schedules = self
            .guard_project_schedules(&id)
            .map_err(io::Error::other)?;
        let _workflows = self
            .guard_project_workflows(&id)
            .map_err(io::Error::other)?;
        let _writers = slots
            .iter()
            .map(|slot| {
                let busy = |_| io::Error::other(BUSY);
                Ok((
                    slot.starting_child.try_lock().map_err(busy)?,
                    slot.keeping.try_lock().map_err(busy)?,
                ))
            })
            .collect::<io::Result<Vec<_>>>()?;
        let mut snapshot = inspect(&slots).map_err(io::Error::other)?;
        if (snapshot.count, snapshot.revision) != (request.count, request.revision) {
            return Err(io::Error::other(CHANGED));
        }
        let archive = self.0.archive.as_ref().ok_or(io::ErrorKind::NotConnected)?;
        archive.delete_project(
            &request.root,
            slots.iter().map(|s| s.id.clone()).collect(),
            profile,
        )?;
        let mut idle = Vec::new();
        for inner in &mut snapshot.threads {
            inner.closed = true;
            inner.deleted = true;
            inner.link = None;
            inner.thread.retire();
            inner.thread.replace_archive(None);
            idle.extend(inner.thread.halt());
            inner.watched = None;
        }
        let mut lists = lock(&self.0.lists);
        for (slot, inner) in slots.iter().zip(&snapshot.threads) {
            lists.remove_thread(&slot.id, inner.thread.record().side_chat_parent());
            if lists.listed.remove(&slot.id).is_some() {
                lists.push(ListChange::ThreadRemoved(slot.id.clone()));
            }
        }
        lists.loaded.remove(&request.root);
        lists.damaged.remove(&request.root);
        drop(lists);
        drop(snapshot);
        drop(idle);
        Ok(())
    }
}
