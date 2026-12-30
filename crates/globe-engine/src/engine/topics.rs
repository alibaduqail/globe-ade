use super::{Acted, By, Done, Reply, SupervisedId, ThreadHandle, link, lock};
use crate::{
    history::millis,
    thread::{Refusal, Thread, TopicSnooze},
};
use globe_core::thread_group::ThreadGroup;
use std::{collections::HashSet, time::SystemTime};

fn can_share_topic(thread: &Thread) -> bool {
    let record = thread.record();
    thread.open()
        && record.board_agent().is_none()
        && record.side_chat_parent().is_none()
        && record.delegation().is_none()
        && !record
            .deliveries
            .first()
            .and_then(|d| SupervisedId::from_delivery(&d.id))
            .is_some_and(|id| id.launch && id.command.starts_with("orbit.workflow."))
}

impl ThreadHandle {
    // Only a newly saved fork asks. Loading a thread again must never undo a leave.
    pub(crate) fn inherit_fork_topic(&self, before: u64) {
        if self.engine.0.linked.is_some() {
            let _ = self.request_save(link::Save::ForkTopic { before });
            return;
        }
        let Some(parent) = self
            .read_open(|t| {
                let record = t.record();
                if !record.only_inherited() || !can_share_topic(t) {
                    return None;
                }
                self.engine.thread(&record.parent()?.thread)
            })
            .flatten()
            .filter(|p| p.slot.space == self.slot.space && p.id() != self.id())
        else {
            return;
        };
        let _reservation = lock(&parent.slot.starting_child);
        let Some((group, new)) = parent
            .read_open(|t| {
                if !can_share_topic(t) || !self.engine.thread_groups_enabled() {
                    return None;
                }
                match &t.record().group {
                    Some(group) => Some((group.clone(), false)),
                    None if t.group_revision() == before
                        && !t.held()
                        && t.preparing().is_none()
                        && t.save_error().is_none() =>
                    {
                        Some((ThreadGroup::from_title(&t.record().title), true))
                    }
                    None => None,
                }
            })
            .flatten()
        else {
            return;
        };

        // A refused or failed child save must not leave the source in a new topic.
        let join = |handle: &ThreadHandle, revision: u64| {
            let saved = handle.client(|inner, _| {
                let t = &mut inner.thread;
                if inner.closed
                    || !self.engine.thread_groups_enabled()
                    || !can_share_topic(t)
                    || t.group_revision() != revision
                    || t.record().group.is_some()
                {
                    return None;
                }
                let (_, saving) = t.save_agent_group(Some(group.clone()), None).ok()?;
                let (send, saved) = async_channel::bounded(1);
                handle.wait_for(Reply::Save(saving, Some(send)));
                Some(saved)
            });
            saved.is_some_and(|reply| matches!(reply.recv_blocking(), Ok(Ok(()))))
        };
        if join(self, 0)
            && new
            && self.read_open(|t| t.record().group.as_ref() == Some(&group)) == Some(true)
        {
            join(&parent, before);
        }
    }

    pub(super) fn snooze_topic(
        &self,
        current: &mut Thread,
        group_id: &str,
        members: &[String],
        change: TopicSnooze,
    ) -> Acted {
        if !members.iter().any(|id| id == self.id()) {
            return Err(Refusal::Outdated);
        }
        self.change_topic_snooze(
            current,
            group_id,
            members,
            change,
            |_| true,
            |_, thread| thread.save(),
        )?;
        Ok(Done::Yes)
    }

    pub(super) fn change_topic_snooze(
        &self,
        current: &mut Thread,
        group_id: &str,
        members: &[String],
        change: TopicSnooze,
        allowed: impl Fn(&Thread) -> bool,
        mut save: impl FnMut(&ThreadHandle, &mut Thread),
    ) -> Result<(), Refusal> {
        let mut ids: HashSet<_> = members.iter().map(String::as_str).collect();
        let include_current = ids.remove(self.id());
        let handles = ids
            .into_iter()
            .map(|id| self.engine.thread(id).ok_or(Refusal::Outdated))
            .collect::<Result<Vec<_>, _>>()?;
        // The caller already holds one thread. Never wait for another while
        // checking the whole selection, even when two members act at once.
        let mut others = Vec::with_capacity(handles.len());
        for handle in &handles {
            let inner = handle.slot.inner.try_lock().map_err(|_| Refusal::Busy)?;
            if inner.closed {
                return Err(Refusal::NotOpen);
            }
            others.push((handle, inner));
        }
        if !self.engine.thread_groups_enabled() {
            return Err(Refusal::SettingsChanged);
        }
        if let TopicSnooze::Snooze { until_ms: Some(at) } = change
            && at <= millis(SystemTime::now())
        {
            return Err(Refusal::Outdated);
        }
        let check = |t: &Thread| {
            let summary = t.summary();
            if !allowed(t)
                || t.record().board_agent().is_some()
                || t.record().side_chat_parent().is_some()
                || summary.group.as_ref().is_none_or(|g| g.id != group_id)
                || !change.targets(&summary)
            {
                return Err(Refusal::Outdated);
            }
            if t.held()
                || summary.unsaved
                || matches!(change, TopicSnooze::Snooze { .. })
                    && (!summary.can_snooze || t.preparing().is_some())
            {
                return Err(Refusal::Busy);
            }
            Ok(())
        };
        if include_current {
            check(current)?;
        }
        for (_, inner) in &others {
            check(&inner.thread)?;
        }
        for (handle, inner) in &mut others {
            inner.thread.change_snooze(change);
            save(handle, &mut inner.thread);
        }
        if include_current {
            current.change_snooze(change);
            save(self, current);
        }
        for (handle, mut inner) in others {
            handle.carry_out(&mut inner, By::Client);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Engine, history::Record, thread::Action};

    #[test]
    fn topic_snooze_checks_every_member_before_changing_any_thread() {
        let engine = Engine::new(None);
        let adopt = |name: &str| {
            let mut record = Record::new(name.into());
            record.group = Some(ThreadGroup {
                id: "topic".into(),
                name: name.into(),
                icon: None,
            });
            record.draft = name.into();
            engine.adopt(record, Default::default())
        };
        let anchor = adopt("Alpha");
        let other = adopt("Beta");
        let change = |change| {
            anchor.desk(Action::TopicSnooze {
                group_id: "topic".into(),
                members: vec![anchor.id().into(), other.id().into()],
                change,
            })
        };
        let sleep = TopicSnooze::Snooze { until_ms: None };
        assert!(change(sleep).is_err());
        engine.set_thread_groups_enabled(true);
        other.desk(Action::Hold(true)).unwrap();
        assert!(change(sleep).is_err());
        assert!(!anchor.record().visibility.snoozed());
        other.desk(Action::Hold(false)).unwrap();
        assert!(change(TopicSnooze::Snooze { until_ms: Some(1) }).is_err());
        assert_eq!(change(sleep), Ok(Done::Yes));
        assert!(anchor.record().visibility.snoozed());
        assert!(other.record().visibility.snoozed());
        assert_eq!(change(TopicSnooze::Wake), Ok(Done::Yes));
        other
            .desk(Action::SetGroup {
                expected: other.record().group,
                group: None,
            })
            .unwrap();
        assert!(change(sleep).is_err());
        assert!(!anchor.record().visibility.snoozed());
        assert!(!other.record().visibility.snoozed());
        assert_eq!(other.record().draft, "Beta");
        engine.shutdown();
    }
}
