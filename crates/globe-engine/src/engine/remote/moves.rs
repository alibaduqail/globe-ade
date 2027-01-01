use super::{
    Accepted, Engine, Feed, Rejection, Reservation, SupervisedId,
    copy::{check_destination, copy_record},
    lock,
};
use crate::{engine::Space, history::History};
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use globe_core::{git::Target, portable::ThreadCopy};
use sha2::{Digest, Sha256};
use uuid::Uuid;

impl Engine {
    /// Save a reviewed conversation in the checkout that `place` makes for its
    /// ID. The same origin always gets the same ID, so a repeated import finds
    /// the first one. No agent or setup starts.
    pub(in crate::engine) fn import_move(
        &self,
        space: &Space,
        copy: ThreadCopy,
        title: &str,
        origin: &str,
        place: impl FnOnce(&str) -> Result<Target, String>,
    ) -> Result<(String, bool), Rejection> {
        let root = self.local_copy_root(space)?;
        if space.model.validate().is_err() {
            return Err(Rejection::SettingsChanged);
        }
        let project = space.id();
        let copy_id = copy
            .copy_id(&project)
            .ok_or(Rejection::Invalid("Invalid conversation copy."))?;
        let source = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(origin.as_bytes()));
        let command = format!("orbit.copy.move.v1:{source}");
        let id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("{project}:{command}").as_bytes(),
        )
        .to_string();
        let key = SupervisedId {
            launched_by: None,
            project,
            command,
            message: None,
            fingerprint: Sha256::digest(format!("{copy_id}:{title}").as_bytes()).into(),
            launch: true,
            images: Vec::new(),
        };
        let change = key.encode()?;
        // Only a saved receipt is remembered, so a failed attempt can be repeated.
        let _importing = {
            let mut lists = lock(&self.0.lists);
            check_destination(&lists, space)?;
            if !lists.reserved.insert(change.clone()) {
                return Err(Rejection::Busy);
            }
            Reservation {
                engine: self,
                id: change.clone(),
            }
        };
        if let Some(previous) = self.supervised_outcome(&key) {
            let saved = previous
                .recv_blocking()
                .map_err(|_| Rejection::OutcomeUnknown)??;
            let there = self.thread(&id).is_some_and(|handle| {
                handle.read(|thread| {
                    thread.record().project == space.root
                        && thread
                            .record()
                            .deliveries
                            .first()
                            .is_some_and(|d| d.id == change)
                })
            });
            return if there && saved == Accepted::ThreadStarted(id.clone()) {
                Ok((id, false))
            } else {
                Err(Rejection::NotFound)
            };
        }
        let mut record = copy_record(space, copy, title.to_owned(), change);
        record.id.clone_from(&id);
        let _reservation = self.reserve_draft(&record, true)?;
        let target = place(&id).map_err(Rejection::Failed)?;
        let record = record.in_worktree(target.tree);
        // Publish the complete folder at once, after the checkout that it names.
        let stage = tempfile::tempdir_in(root).map_err(|_| Rejection::CouldNotSave)?;
        History::new(stage.path().to_owned())
            .save(&record)
            .map_err(|_| Rejection::CouldNotSave)?;
        let joining = self.0.profile_saves.joining();
        check_destination(&lock(&self.0.lists), space)?;
        History::new(root.to_owned())
            .publish_fork(&record, stage.path())
            .map_err(|_| Rejection::CouldNotSave)?;
        let handle = self.adopt_joined(record, space.model.clone(), joining);
        self.tell_desk(Feed::Created(handle));
        Ok((id, true))
    }
}
