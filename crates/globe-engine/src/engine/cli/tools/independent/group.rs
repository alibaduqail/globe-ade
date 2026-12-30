use super::{Space, Thread, ThreadHandle, can_launch, lock, owned};
use globe_core::thread_group::ThreadGroup;

pub(super) fn at_launch(parent: &ThreadHandle) -> Option<u64> {
    if !parent.engine.thread_groups_enabled() {
        return None;
    }
    parent.read_open(Thread::group_revision)
}

pub(super) fn share(
    parent: &ThreadHandle,
    key: &str,
    child: &ThreadHandle,
    space: &Space,
    before: u64,
) {
    // Serialize topic selection after provider startup. Saving the child first
    // keeps a refused join from ever putting the parent in an empty topic.
    let _reservation = lock(&parent.slot.starting_child);
    let eligible = |t: &Thread| {
        can_launch(t) && t.permits_tools(key) && t.record().side_chat_parent().is_none()
    };
    let Some((group, new)) = parent
        .read_open(|t| {
            if !eligible(t) || !parent.in_project(&lock(&parent.engine.0.lists), space) {
                return None;
            }
            Some(match &t.record().group {
                Some(group) => (group.clone(), false),
                None if t.group_revision() == before => {
                    (ThreadGroup::from_title(&t.record().title), true)
                }
                None => return None,
            })
        })
        .flatten()
    else {
        return;
    };
    let joined = join(child, space, &group, |t| {
        owned(parent, t, false).is_some() && t.group_revision() == 0
    });
    if new && joined && child.read_open(|t| t.record().group.as_ref() == Some(&group)) == Some(true)
    {
        join(parent, space, &group, |t| {
            eligible(t) && t.group_revision() == before
        });
    }
}

fn join(
    handle: &ThreadHandle,
    space: &Space,
    group: &ThreadGroup,
    eligible: impl FnOnce(&Thread) -> bool,
) -> bool {
    let saved = handle.client(|inner, _| {
        let thread = &mut inner.thread;
        if inner.closed
            || !handle.engine.thread_groups_enabled()
            || thread.record().group.is_some()
            || !eligible(thread)
        {
            return None;
        }
        let lists = lock(&handle.engine.0.lists);
        if !handle.in_project(&lists, space) {
            return None;
        }
        let (_, saving) = thread.save_agent_group(Some(group.clone()), None).ok()?;
        let (send, saved) = async_channel::bounded(1);
        handle.wait_for(crate::engine::Reply::Save(saving, Some(send)));
        Some(saved)
    });
    saved.is_some_and(|saved| matches!(saved.recv_blocking(), Ok(Ok(()))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::Record;

    #[test]
    fn an_in_flight_launch_respects_a_manual_join_then_leave() {
        let mut record = Record::new("/example".into());
        record
            .session
            .import_exchange("Question".into(), "Answer".into());
        let mut parent = Thread::new(record, None, Default::default());
        let before = parent.group_revision();
        parent
            .set_group(Some(ThreadGroup::from_title("Review")), None)
            .unwrap();
        parent.set_group(None, None).unwrap();
        assert!(parent.record().group.is_none());
        assert_ne!(parent.group_revision(), before);
    }
}
