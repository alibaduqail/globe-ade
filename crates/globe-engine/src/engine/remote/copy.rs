use super::{
    Accepted, Engine, Feed, Model, Pending, Rejection, Reservation, SupervisedId, answered, lock,
    supervised,
};
use crate::{
    engine::{Lists, Space},
    history::{Delivered, Delivery, History, Record, Source, WorkspaceChoice, named_after},
    thread::Thread,
};
use base64::{Engine as _, prelude::BASE64_URL_SAFE_NO_PAD};
use globe_core::{
    policy::{self, Capability},
    portable::{ThreadCopy, shareable_text},
    runtime::Permissions,
};
use sha2::{Digest, Sha256};
use std::path::Path;
use uuid::Uuid;

pub(super) fn check_destination(lists: &Lists, space: &Space) -> Result<(), Rejection> {
    if lists.closed || !lists.spaces.contains(space) {
        return Err(Rejection::NotFound);
    }
    if !lists.loaded.contains(&space.root) || lists.damaged.contains(&space.root) {
        return Err(Rejection::Busy);
    }
    Ok(())
}

impl Engine {
    pub fn accepts_copy(&self, space: &Space) -> bool {
        supervised::built_in(&space.model)
            && self.catalog().check_policy(&space.model).is_ok()
            && if self.0.linked.is_some() {
                self.caught_up()
                    && policy::current()
                        .require(Capability::LinkedEnvironments)
                        .is_ok()
                    && policy::current().check_mode(Permissions::Manual).is_ok()
            } else {
                self.can_import_copy()
            }
    }

    pub fn can_import_copy(&self) -> bool {
        self.0.linked.is_none()
            && self
                .0
                .archive
                .as_ref()
                .and_then(|archive| archive.writable_root())
                .is_some()
            && policy::current()
                .require(Capability::LinkedEnvironments)
                .is_ok()
            && policy::current().check_mode(Permissions::Manual).is_ok()
    }

    pub(super) fn local_copy_root(&self, space: &Space) -> Result<&Path, Rejection> {
        if self.0.linked.is_some() || !self.accepts_copy(space) {
            return Err(Rejection::SettingsChanged);
        }
        self.0
            .archive
            .as_ref()
            .and_then(|archive| archive.writable_root())
            .ok_or(Rejection::CouldNotSave)
    }

    /// Save the conversation and its receipt in the same archive entry.
    /// This never creates a provider session or schedules a prompt.
    pub fn import_copy(&self, space: &Space, copy: ThreadCopy) -> Pending {
        let project = space.id();
        let Some(id) = copy.copy_id(&project) else {
            return answered(Err(Rejection::Invalid("Invalid conversation copy.")));
        };
        if self.0.linked.is_some() {
            if !self.spaces().contains(space) {
                return answered(Err(Rejection::NotFound));
            }
            return answered(self.request_copy(project, copy));
        }
        // The durable copy and its live slot enter the reviewed project together.
        let joining = self.0.profile_saves.joining();
        let root = match self.local_copy_root(space) {
            Ok(root) => root,
            Err(error) => return answered(Err(error)),
        };
        let key = SupervisedId {
            launched_by: None,
            project,
            command: format!("orbit.copy.v1:{id}"),
            message: None,
            fingerprint: Sha256::digest(id.as_bytes()).into(),
            launch: true,
            images: Vec::new(),
        };
        let change = match key.encode() {
            Ok(change) => change,
            Err(error) => return answered(Err(error)),
        };
        // Only a committed receipt is remembered. A failed disk write
        // releases the reservation, so a later explicit retry can succeed.
        let _reservation = {
            let mut lists = lock(&self.0.lists);
            if let Err(error) = check_destination(&lists, space) {
                return answered(Err(error));
            }
            if !lists.reserved.insert(change.clone()) {
                return answered(Err(Rejection::Busy));
            }
            Reservation {
                engine: self,
                id: change.clone(),
            }
        };
        if let Some(previous) = self.supervised_outcome(&key) {
            return previous;
        }
        let title = format!("Copy · {}", named_after(&copy.turns[0].user));
        let record = copy_record(space, copy, title, change);
        let history = History::new(root.to_owned());
        if !matches!(history.import(&record), Ok(true)) {
            return answered(Err(Rejection::CouldNotSave));
        }
        let id = record.id.clone();
        let handle = self.adopt_joined(record, space.model.clone(), joining);
        self.tell_desk(Feed::Created(handle));
        answered(Ok(Accepted::ThreadStarted(id)))
    }

    /// The receiving gateway authenticates the link and supplies the canonical
    /// origin. Only the archive owner may accept a reviewed handoff.
    pub fn import_handoff(
        &self,
        space: &Space,
        copy: ThreadCopy,
        origin: &str,
        title: &str,
        continuation: Option<&str>,
    ) -> Result<(String, bool), Rejection> {
        let root = self.local_copy_root(space)?;
        if space.model.validate().is_err()
            || !policy::current().allows(Capability::Remote)
            || !policy::current().allows(Capability::McpGateway)
        {
            return Err(Rejection::SettingsChanged);
        }
        if origin.trim().is_empty()
            || !shareable_text(title)
            || title.chars().count() > 120
            || title.chars().any(char::is_control)
        {
            return Err(Rejection::Invalid("Invalid handoff origin or title."));
        }
        if continuation.is_some_and(|text| !Thread::valid_continuation(text)) {
            return Err(Rejection::Invalid("Invalid handoff draft."));
        }
        let project = space.id();
        let copy_id = copy
            .copy_id(&project)
            .ok_or(Rejection::Invalid("Invalid conversation copy."))?;
        // Project deletion retains only thread IDs. The same origin must
        // still hit that tombstone even if the sender changes the content.
        let source = BASE64_URL_SAFE_NO_PAD.encode(Sha256::digest(origin.as_bytes()));
        let command = format!("orbit.copy.handoff.v1:{source}");
        let id = Uuid::new_v5(
            &Uuid::NAMESPACE_URL,
            format!("{project}:{command}").as_bytes(),
        )
        .to_string();
        // Existing receipts have no draft. Keep their original fingerprint.
        let reviewed = match continuation {
            Some(text) => serde_json::json!([copy_id, title, text]).to_string(),
            None => format!("{copy_id}:{title}"),
        };
        let change = SupervisedId {
            launched_by: Some(format!("handoff:{source}")),
            project,
            command,
            message: None,
            fingerprint: Sha256::digest(reviewed.as_bytes()).into(),
            launch: true,
            images: Vec::new(),
        }
        .encode()?;
        let joining = self.0.profile_saves.joining();
        check_destination(&lock(&self.0.lists), space)?;
        let mut created = false;
        let create = || {
            let mut record = copy_record(space, copy, title.to_owned(), change.clone());
            record.id.clone_from(&id);
            if let Some(text) = continuation {
                record.draft = text.to_owned();
            }
            let _reservation = self.reserve_draft(&record, false)?;
            // Publish the complete folder at once. An interrupted write must
            // not leave an empty directory reserving this deterministic ID.
            let stage = tempfile::tempdir_in(root).map_err(|_| Rejection::CouldNotSave)?;
            History::new(stage.path().to_owned())
                .save(&record)
                .map_err(|_| Rejection::CouldNotSave)?;
            check_destination(&lock(&self.0.lists), space)?;
            History::new(root.to_owned())
                .publish_fork(&record, stage.path())
                .map_err(|_| Rejection::CouldNotSave)?;
            let handle = self.adopt_joined(record, space.model.clone(), joining);
            self.tell_desk(Feed::Created(handle));
            created = true;
            Ok(Accepted::ThreadStarted(id.clone()))
        };
        // Only another synchronous import can own this reserved copy key.
        let pending = self.once(&change, || Some(create()));
        let accepted = pending
            .recv_blocking()
            .map_err(|_| Rejection::OutcomeUnknown)??;
        let handle = self.thread(&id).ok_or(Rejection::NotFound)?;
        let visible = handle.read_open(|thread| {
            thread.visible_in(space)
                && thread
                    .record()
                    .deliveries
                    .first()
                    .is_some_and(|delivery| delivery.id == change)
        });
        if !matches!(accepted, Accepted::ThreadStarted(saved) if saved == id)
            || visible != Some(true)
        {
            return Err(Rejection::NotFound);
        }
        Ok((id, created))
    }
}

pub(super) fn copy_record(
    space: &Space,
    copy: ThreadCopy,
    title: String,
    change: String,
) -> Record {
    let mut record = portable_record(space, &space.model, copy, title);
    record.deliveries.push(Delivery {
        id: change,
        turn: Some(0),
        followup: None,
        cancelled: false,
        asked: Delivered::Thread,
    });
    record
}

pub(super) fn portable_record(
    space: &Space,
    model: &Model,
    copy: ThreadCopy,
    title: String,
) -> Record {
    let mut record = Record::new_in_workspace(space.root.clone(), WorkspaceChoice::Project);
    record.title = title;
    record.permissions = Permissions::Manual;
    record.model = Some(model.clone());
    for (i, turn) in copy.turns.into_iter().enumerate() {
        record.session.import_exchange(turn.user, turn.assistant);
        record.sources.insert(
            i,
            Source {
                external_author: Some("Previous assistant".into()),
                model: model.clone(),
                ..Source::default()
            },
        );
    }
    record.touch();
    record
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{archive::Worker, saved_file};
    use globe_core::portable::Exchange;
    use std::io::Write;

    #[test]
    fn handoff_import_cannot_resurrect_a_deleted_project_thread_after_restart() {
        let project = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let space = Space {
            root: project.path().to_owned(),
            name: "Project".into(),
            symbol: "P".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        };
        let open = || {
            let engine = Engine::new(Some(Worker::start(data.path().to_owned())));
            engine.set_spaces(vec![space.clone()]);
            engine.load(&space.root, space.model.clone()).unwrap();
            engine
        };
        let copy = ThreadCopy::select(
            "original",
            1,
            [Exchange {
                user: "Review".into(),
                assistant: "Done".into(),
            }]
            .into_iter(),
        )
        .unwrap();
        let origin = r#"["peer","original","move-1"]"#;
        let engine = open();
        let (id, created) = engine
            .import_handoff(&space, copy.clone(), origin, "Review", None)
            .unwrap();
        assert!(created);
        engine.shutdown();
        let engine = open();
        assert_eq!(
            engine.import_handoff(&space, copy.clone(), origin, "Review", None),
            Ok((id.clone(), false))
        );
        assert_eq!(
            engine.import_handoff(&space, copy.clone(), origin, "Changed", None),
            Err(Rejection::SettingsChanged)
        );
        assert_eq!(engine.project_threads(&space).len(), 1);
        engine.shutdown();
        let mut worker = Worker::start(data.path().to_owned());
        let profile =
            saved_file::prepare(data.path(), |file| file.write_all(br#"{"projects":[]}"#)).unwrap();
        worker
            .archive
            .delete_project(&space.root, vec![id], profile)
            .unwrap();
        worker.finish();
        let engine = open();
        for title in ["Review", "Changed"] {
            assert_eq!(
                engine.import_handoff(&space, copy.clone(), origin, title, None),
                Err(Rejection::SettingsChanged)
            );
        }
        assert!(
            History::new(data.path().to_owned())
                .load(&space.root)
                .unwrap()
                .is_empty()
        );
        engine.shutdown();
    }
}
