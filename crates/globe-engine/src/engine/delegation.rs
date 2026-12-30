//! Completion belongs to a particular launch. A late report from an older run
//! must neither wake a stopped parent nor replace a newer follow-up.
use super::{By, Inner, Model, Slot, State, ThreadHandle, Uuid, Weak};
use crate::history::Delivered;
use globe_core::runtime::Permissions;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

#[derive(Default)]
pub(super) struct Tasks {
    children: BTreeMap<String, Child>,
    report: Option<Report>,
}

struct Run {
    slot: Weak<Slot>,
    stopped: AtomicBool,
}

struct Report {
    parent: Weak<Slot>,
    run: Arc<Run>,
}

struct Child {
    run: Arc<Run>,
    notify: Option<(Model, Permissions)>,
    finished: bool,
}

impl ThreadHandle {
    pub(super) fn track_task(&self, child: &Self, key: Option<&str>) -> bool {
        let run = Arc::new(Run {
            slot: Arc::downgrade(&child.slot),
            stopped: AtomicBool::new(false),
        });
        let active = self.act(By::Engine, |inner| {
            let parent = &mut inner.thread;
            if inner.closed
                || !parent.open()
                || parent.stopping()
                || key.is_some_and(|key| !parent.permits_tools(key))
            {
                return false;
            }
            let notify = key
                .is_some()
                .then(|| (parent.active_choice().clone(), parent.record().permissions));
            inner.tasks.children.insert(
                child.id().to_owned(),
                Child {
                    run: run.clone(),
                    notify,
                    finished: false,
                },
            );
            parent.set_delegating(true);
            true
        });
        if active {
            child.act(By::Engine, |inner| {
                if run.stopped.load(Ordering::Acquire) {
                    let _ = inner.thread.stop();
                } else {
                    inner.tasks.report = Some(Report {
                        parent: Arc::downgrade(&self.slot),
                        run,
                    });
                }
            });
        }
        active
    }

    pub(super) fn read_task<T>(
        &self,
        child: &Self,
        read: impl FnOnce(&super::Thread) -> Result<(T, bool), String>,
    ) -> Result<T, String> {
        let run = self
            .lock()
            .tasks
            .children
            .get(child.id())
            .map(|task| task.run.clone());
        let (reply, complete) = child.read(|thread| {
            (
                read(thread),
                !thread.at_work()
                    && thread.saving_reply().is_none()
                    && (thread.queue().is_empty() || thread.queue().paused()),
            )
        });
        if complete
            && matches!(&reply, Ok((_, true)))
            && let Some(run) = run
        {
            self.act(By::Engine, |inner| {
                if let Some(task) = inner.tasks.children.get_mut(child.id())
                    && Arc::ptr_eq(&task.run, &run)
                {
                    task.notify = None;
                    task.finished = true;
                }
            });
        }
        reply.map(|(value, _)| value)
    }

    fn stop_task(&self, run: Arc<Run>) {
        run.stopped.store(true, Ordering::Release);
        let Some(slot) = run.slot.upgrade() else {
            return;
        };
        let handle = self.engine.handle(slot);
        thread::spawn(move || {
            handle.act(By::Engine, |inner| {
                if inner
                    .tasks
                    .report
                    .as_ref()
                    .is_some_and(|report| Arc::ptr_eq(&report.run, &run))
                {
                    let _ = inner.thread.stop();
                }
            });
        });
    }

    pub(super) fn complete_tasks(&self, inner: &mut Inner) {
        let active = &mut inner.thread;
        if inner.tasks.report.is_some()
            && (inner.closed
                || (!active.at_work()
                    && active.saving_reply().is_none()
                    && (active.queue().is_empty() || active.queue().paused())))
            && let Some(Report { parent, run }) = inner.tasks.report.take()
            && let Some(slot) = parent.upgrade()
        {
            let parent = self.engine.handle(slot);
            let id = self.slot.id.clone();
            // Never lock another thread while holding the child's lock.
            thread::spawn(move || {
                parent.act(By::Engine, |state| {
                    if let Some(task) = state.tasks.children.get_mut(&id)
                        && Arc::ptr_eq(&task.run, &run)
                    {
                        task.finished = true;
                    }
                });
            });
        }
        let children = &mut inner.tasks.children;
        if children.is_empty() {
            return;
        }
        if inner.closed || !active.delegating() || active.stopping() {
            for task in std::mem::take(children)
                .into_values()
                .filter(|t| !t.finished)
            {
                self.stop_task(task.run);
            }
            active.set_delegating(false);
            return;
        }
        let ready = !active.busy()
            && !active.held()
            && active.saving_reply().is_none()
            && (active.queue().is_empty() || active.queue().paused());
        let mut notices = Vec::new();
        children.retain(|id, task| {
            if !task.finished {
                return true;
            }
            let Some((model, permissions)) = &task.notify else {
                return false;
            };
            if !ready {
                return true;
            }
            if active.open()
                && !active.queue().paused()
                && active.choice() == model
                && active.record().permissions == *permissions
                && !matches!(
                    active.state(),
                    State::Stopped | State::CutOff | State::Failed | State::Error
                )
            {
                notices.push(id.clone());
            }
            false
        });
        active.set_delegating(!children.is_empty());
        if !notices.is_empty() {
            let text = format!(
                "Delegated work finished. Read the result of each task with task_status. Task IDs: {}",
                notices.join(", ")
            );
            let id = Uuid::new_v4().to_string();
            if active
                .submit_as(
                    &self.engine.catalog(),
                    text.clone().into(),
                    Some((id, Delivered::Prompt)),
                )
                .is_ok()
            {
                inner.theirs = Some(text);
            }
        }
    }
}
