//! Project-scoped edits to visible, previously sent threads.
use super::{Rejection, ThreadHandle, lock};
use crate::{
    engine::{Heard, Space},
    models::Catalog,
    thread::{Queue, QueueChange, State, Thread},
};
use globe_core::thread_group::ThreadGroup;

impl ThreadHandle {
    fn edit_visible<T>(
        &self,
        space: &Space,
        edit: impl FnOnce(&mut Thread, &Catalog) -> Result<T, Rejection>,
    ) -> Result<T, Rejection> {
        self.client(|inner, catalog| {
            let thread = &mut inner.thread;
            let lists = lock(&self.engine.0.lists);
            if inner.closed
                || self.engine.0.linked.is_some()
                || !self.in_project(&lists, space)
                || thread.record().project != space.root
                || thread.record().local_only()
                || !thread.open()
                || thread.record().unsent()
                || matches!(thread.state(), State::Draft | State::New)
            {
                return Err(Rejection::NotFound);
            }
            if thread.held() {
                return Err(Rejection::Busy);
            }
            if thread.save_error().is_some() {
                return Err(Rejection::CouldNotSave);
            }
            edit(thread, catalog)
        })
    }

    pub fn force_stop_supervised(&self, space: &Space, run: &str) -> Result<(), Rejection> {
        let stopped = self.edit_visible(space, |thread, _| {
            let record = thread.record();
            if !thread.supervised() || record.delegated_by().is_some() {
                return Err(Rejection::SettingsChanged);
            }
            let last = record
                .turn_count()
                .checked_sub(1)
                .ok_or(Rejection::NotFound)?;
            if record.run_id(last) != run {
                return Err(Rejection::TurnEnded);
            }
            // A finished run can still own background work. Ordinary
            // run interrupts have no target after the reply has ended.
            if (thread.busy() || thread.delegating()) && !thread.stopping() {
                return Err(Rejection::Invalid(
                    "Request Stop before forcing this run to end.",
                ));
            }
            thread.force_stop_agent().map_err(Into::into)
        })?;
        if let Some((agent, runtime)) = stopped {
            self.join_stopped_agent(agent, runtime);
        }
        Ok(())
    }

    pub(in crate::engine) fn join_stopped_agent(
        &self,
        agent: u64,
        runtime: globe_core::runtime::Runtime,
    ) {
        // Both joins can wait for provider I/O. Keep the locks free for the
        // reader to deliver partial replies, including the last interrupt.
        drop(runtime);
        let reader = {
            let mut inner = self.lock();
            if inner.closed || inner.thread.agent() != Some(agent) {
                return;
            }
            inner.pump.take()
        };
        if let Some(reader) = reader {
            let _ = reader.join();
        }
        self.client(|inner, catalog| {
            if !inner.closed && inner.thread.agent() == Some(agent) {
                inner.thread.finish_force_stop(catalog);
                inner.news.heard = Heard::More;
            }
        });
    }

    /// Resolve both queue positions under the lock that performs the edit.
    pub fn change_supervised_queue(
        &self,
        space: &Space,
        pick: impl FnOnce(&Queue) -> Result<(usize, QueueChange), Rejection>,
    ) -> Result<(), Rejection> {
        self.change_direct_queue(space, |thread| {
            if !thread.supervised() {
                return Err(Rejection::SettingsChanged);
            }
            pick(thread.queue())
        })
    }

    pub fn change_direct_queue(
        &self,
        space: &Space,
        pick: impl FnOnce(&Thread) -> Result<(usize, QueueChange), Rejection>,
    ) -> Result<(), Rejection> {
        let _prompts = self.engine.remote_submission()?;
        self.edit_visible(space, |thread, catalog| {
            if !thread.record().opened()
                || !(thread.supervised() || thread.shared_acp_queue(catalog))
            {
                return Err(Rejection::SettingsChanged);
            }
            let (number, change) = pick(thread)?;
            thread.change_queued(catalog, number, change)?;
            Ok(())
        })
    }

    pub fn set_remote_title(&self, space: &Space, title: &str) -> Result<(), Rejection> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > 120 || title.chars().any(char::is_control) {
            return Err(Rejection::Invalid("Invalid thread title."));
        }
        self.edit_visible(space, |thread, _| {
            if thread.record().title != title {
                thread.rename(title)?;
            }
            Ok(())
        })
    }

    pub fn set_remote_group(
        &self,
        space: &Space,
        group: Option<ThreadGroup>,
        expected: Option<Option<ThreadGroup>>,
    ) -> Result<(), Rejection> {
        self.edit_visible(space, |thread, _| {
            if !self.engine.thread_groups_enabled() {
                return Err(Rejection::SettingsChanged);
            }
            thread.set_group(group, expected.as_ref().map(Option::as_ref))?;
            Ok(())
        })
    }

    pub fn set_supervised_model(
        &self,
        space: &Space,
        model: super::Model,
    ) -> Result<(), Rejection> {
        use globe_core::runtime::InteractionMode;
        self.edit_visible(space, |thread, catalog| {
            if !thread.supervised()
                || !super::supervised::built_in(&model)
                || thread.record().interaction != InteractionMode::Default
                || thread
                    .agent_modes()
                    .is_some_and(|(_, mode)| mode == InteractionMode::Plan)
            {
                return Err(Rejection::SettingsChanged);
            }
            if thread.busy() || !thread.queue().is_empty() {
                return Err(Rejection::Busy);
            }
            if model.validate().is_err() || (model.id.is_some() && catalog.find(&model).is_none()) {
                return Err(Rejection::Invalid("Choose a model listed by this host."));
            }
            catalog.check_policy(&model).map_err(Rejection::Failed)?;
            if thread.choice() != &model {
                thread.forget_lost_permissions();
                thread.set_model(catalog, model);
                thread.clear_effort();
            }
            Ok(())
        })
    }

    pub fn set_supervised_group(
        &self,
        space: &Space,
        group: Option<ThreadGroup>,
    ) -> Result<Option<ThreadGroup>, Rejection> {
        self.edit_visible(space, |thread, _| {
            if !self.engine.thread_groups_enabled() || !thread.supervised() {
                return Err(Rejection::SettingsChanged);
            }
            thread.set_agent_group(group)?;
            Ok(thread.record().group.clone())
        })
    }

    pub fn set_remote_snooze(
        &self,
        space: &Space,
        deadline: Option<u64>,
        topic: Option<(&str, &[String])>,
    ) -> Result<(), Rejection> {
        use crate::thread::TopicSnooze;
        self.client(|inner, _| {
            let current = &mut inner.thread;
            let allowed = |thread: &Thread| match deadline {
                Some(_) => thread.visible_in(space),
                None => thread.paired_wake_time(space).is_some(),
            };
            if inner.closed
                || self.engine.0.linked.is_some()
                || !self.in_project(&lock(&self.engine.0.lists), space)
                || !allowed(current)
            {
                return Err(Rejection::NotFound);
            }
            if let Some((group, members)) = topic {
                if !members.iter().any(|id| id == self.id()) {
                    return Err(Rejection::SettingsChanged);
                }
                let change = match deadline {
                    Some(_) => TopicSnooze::Snooze { until_ms: deadline },
                    None => TopicSnooze::Wake,
                };
                return self
                    .change_topic_snooze(current, group, members, change, allowed, |_, thread| {
                        thread.save()
                    })
                    .map_err(Into::into);
            }
            if current.held() || current.preparing().is_some() {
                return Err(Rejection::Busy);
            }
            if current.save_error().is_some() {
                return Err(Rejection::CouldNotSave);
            }
            match deadline {
                Some(_) => current.snooze(deadline)?,
                None if !current.wake() => return Err(Rejection::SettingsChanged),
                None => {}
            }
            Ok(())
        })
    }

    pub fn set_remote_pin(&self, space: &Space, pinned: bool) -> Result<(), Rejection> {
        self.edit_visible(space, |thread, _| {
            if thread.record().pinned != pinned {
                thread.toggle_pin()?;
            }
            Ok(())
        })
    }

    pub fn record_remote_visit(&self, space: &Space, visited_ms: u64) -> Result<(), Rejection> {
        self.edit_visible(space, |thread, _| {
            if thread.record().updated_ms <= visited_ms {
                thread.mark_read();
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::{
        engine::{Engine, Rejection, Space},
        history::{Record, Visibility},
        thread::Action,
    };
    use globe_core::{runtime::Permissions, thread_group::ThreadGroup};

    #[test]
    fn a_recorded_topic_receipt_survives_transient_control_eviction() {
        use crate::engine::SupervisedId;
        use serde_json::json;

        let engine = Engine::new(None);
        let command = |n| {
            SupervisedId {
                project: "test".into(),
                command: format!("command-{n}"),
                fingerprint: [0; 32],
                message: None,
                launch: false,
                launched_by: None,
                images: Vec::new(),
            }
            .encode()
            .unwrap()
        };
        let apply = |n, recorded| {
            engine
                .control_once(&command(n), recorded, || Ok(json!({"sequence":n})))
                .recv_blocking()
                .unwrap()
                .unwrap();
        };
        apply(0, true);
        for n in 1..=257 {
            apply(n, false);
        }
        assert!(engine.control_result(&command(1)).is_none());
        engine
            .control_once(&command(0), true, || Err(Rejection::SettingsChanged))
            .recv_blocking()
            .unwrap()
            .unwrap();
        assert_eq!(
            engine.control_result(&command(0)),
            Some(json!({"sequence":0}))
        );
        engine.shutdown();
    }

    fn space(root: &tempfile::TempDir) -> Space {
        Space {
            root: root.path().to_owned(),
            name: "Example".into(),
            symbol: "E".into(),
            colors: (0, 0),
            model: Default::default(),
            instructions: None,
        }
    }

    #[test]
    fn force_stop_rechecks_permissions_and_rejects_delegates_at_the_host() {
        use crate::{
            history::{Delegation, Parent},
            thread::questions,
        };

        let root = tempfile::tempdir().unwrap();
        let space = space(&root);
        let window = Engine::new(None);
        let engine = window.test_owner();
        engine.set_spaces(vec![space.clone()]);
        let mut record = Record::new(space.root.clone());
        record.session.import_exchange("Q".into(), "A".into());
        let parent = engine.adopt(record, space.model.clone());
        let run = questions::run(parent.id(), 0);
        assert_eq!(parent.force_stop_supervised(&space, &run), Ok(()));
        parent
            .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
            .unwrap();
        assert_eq!(
            parent.force_stop_supervised(&space, &run),
            Err(Rejection::SettingsChanged)
        );

        let mut child = Record::new(space.root.clone());
        child.session.import_exchange("Task".into(), "Done".into());
        child.parent = Some(Parent {
            thread: parent.id().into(),
            first: parent.id().into(),
            turn: 0,
            delegation: Some(Delegation {
                run_id: run,
                shared_root: None,
            }),
            side_chat: None,
            side_context: None,
        });
        let child = engine.adopt(child, space.model.clone());
        assert_eq!(
            child.force_stop_supervised(&space, &questions::run(child.id(), 0)),
            Err(Rejection::SettingsChanged)
        );
        window.shutdown();
    }

    #[test]
    fn supervised_group_edits_check_current_permissions_and_return_the_applied_group() {
        let root = tempfile::tempdir().unwrap();
        let space = space(&root);
        let engine = Engine::new(None);
        engine.set_spaces(vec![space.clone()]);
        let mut record = Record::new(space.root.clone());
        record.permissions = Permissions::Manual;
        record.session.import_exchange("Q".into(), "A".into());
        let handle = engine.adopt(record, space.model.clone());
        let group = ThreadGroup {
            id: "qa".into(),
            name: "QA".into(),
            icon: None,
        };
        let changes = engine.watch_thread_groups();
        let other = engine.watch_thread_groups();
        assert_eq!(
            handle.set_supervised_group(&space, Some(group.clone())),
            Err(Rejection::SettingsChanged)
        );
        assert_eq!(
            handle.set_remote_group(&space, Some(group.clone()), None),
            Err(Rejection::SettingsChanged)
        );
        assert!(changes.try_recv().is_err());
        engine.set_thread_groups_enabled(true);
        assert!(changes.try_recv().is_ok());
        engine.set_thread_groups_enabled(true);
        assert!(changes.try_recv().is_err());
        let applied = handle
            .set_supervised_group(&space, Some(group.clone()))
            .unwrap();
        engine.set_thread_groups_enabled(false);
        assert!(changes.try_recv().is_ok());
        assert!(other.try_recv().is_ok());
        assert!(other.try_recv().is_err());
        assert!(
            handle
                .desk(Action::SetGroup {
                    expected: Some(group.clone()),
                    group: None
                })
                .is_err()
        );
        assert_eq!(
            handle.read(|t| t.record().group.clone()),
            Some(group.clone())
        );
        engine.set_thread_groups_enabled(true);
        handle
            .desk(Action::ChangePermissionsAtTheComputer(Permissions::Bypass))
            .unwrap();
        assert_eq!(
            handle.set_supervised_group(&space, None),
            Err(Rejection::SettingsChanged)
        );
        handle
            .set_remote_group(&space, None, Some(Some(group.clone())))
            .unwrap();
        assert!(handle.read(|t| t.record().group.is_none()));
        assert_eq!(applied, Some(group));
        engine.shutdown();
    }

    #[test]
    fn absolute_pin_and_visit_updates_never_reopen_or_change_a_hidden_thread() {
        let root = tempfile::tempdir().unwrap();
        let space = space(&root);
        let engine = Engine::new(None);
        engine.set_spaces(vec![space.clone()]);
        let mut record = Record::new(space.root.clone());
        record
            .session
            .import_exchange("Question".into(), "Answer".into());
        record.updated_ms = 123;
        record.unread = true;
        let handle = engine.adopt(record, space.model.clone());
        handle.set_remote_title(&space, "New title").unwrap();
        handle.set_remote_pin(&space, true).unwrap();
        handle.set_remote_pin(&space, true).unwrap();
        handle.record_remote_visit(&space, 122).unwrap();
        assert!(handle.read(|t| t.record().pinned && t.record().unread));
        handle.record_remote_visit(&space, 123).unwrap();
        assert!(!handle.read(|t| t.record().unread));
        handle.desk(Action::Archive).unwrap();
        assert_eq!(
            handle.set_remote_pin(&space, false),
            Err(Rejection::NotFound)
        );
        assert_eq!(
            handle.set_remote_title(&space, "Hidden"),
            Err(Rejection::NotFound)
        );
        assert!(
            handle.read(|t| t.record().visibility == Visibility::Archived
                && t.record().pinned
                && t.record().title == "New title")
        );
        handle.desk(Action::Unarchive).unwrap();
        engine.set_spaces(vec![]);
        assert_eq!(
            handle.set_remote_pin(&space, false),
            Err(Rejection::NotFound)
        );
        engine.shutdown();
    }
}
