//! The local host owns the phone's widgets. A mutation reads one project's
//! file and replaces it before waking subscribers.
mod content;
mod disk;
mod edits;
mod outside;
#[cfg(test)]
mod tests;

use super::{Engine, Space, lock, watch::Listeners};
use crate::{
    archive::Archive,
    thread::{State, Thread},
};
use jiff::Timestamp;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::sync::{Mutex, MutexGuard};
use uuid::Uuid;

const MAX_WIDGETS: usize = 50;
const OFFLINE: &str = "Home Screen widgets require an open project on the local host.";
const MISSING: &str = "No matching Home Screen widget. Call t3_widget_list.";
const UNREADABLE: &str = "Stored Home Screen widgets are unreadable.";

#[derive(Default)]
pub(super) struct Store {
    writing: Mutex<()>,
    changes: Listeners,
}

impl Store {
    pub(super) fn finish(&self) {
        drop(lock(&self.writing));
    }
}

impl Thread {
    /// Shared by paired thread projections and widgets that open their writer.
    pub fn visible_in(&self, space: &Space) -> bool {
        self.record().project == space.root && self.visible_to_peers()
    }

    pub(super) fn visible_to_peers(&self) -> bool {
        self.open() && self.sent_by_user()
    }

    /// Only operators may reopen a timed snooze. It grants no workspace access.
    pub fn paired_wake_time(&self, space: &Space) -> Option<u64> {
        let until = self.record().visibility.wake_time()?;
        (self.record().project == space.root && !self.settled() && self.sent_by_user())
            .then_some(until)
    }

    fn sent_by_user(&self) -> bool {
        let record = self.record();
        !record.local_only()
            && !record.unsent()
            && !matches!(self.state(), State::Draft | State::New)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Widget {
    id: String,
    thread_id: String,
    title: String,
    elements: Vec<Value>,
    created_at: String,
    updated_at: String,
}

struct Project<'a> {
    _guard: MutexGuard<'a, ()>,
    engine: &'a Engine,
    space: Space,
    file: disk::File<'a>,
    widgets: Vec<Widget>,
}

impl Project<'_> {
    fn active(&self) -> bool {
        self.engine.service_ready(&self.space.id())
    }

    fn visible(&self, thread: &str) -> bool {
        self.engine.thread(thread).and_then(|handle| {
            handle.read_open(|thread| {
                thread.visible_in(&self.space)
                    && thread.record().valid_id()
                    && thread.record().side_chat_parent().is_none()
                    && handle.in_project(&lock(&self.engine.0.lists), &self.space)
            })
        }) == Some(true)
    }

    fn find(&self, id: &str) -> Option<usize> {
        self.widgets
            .iter()
            .position(|widget| widget.id == id && self.visible(&widget.thread_id))
    }

    fn save(&self, writers: &[&str], current: impl FnOnce() -> bool) -> Result<(), String> {
        self.file.save(&self.widgets, || {
            current() && writers.iter().all(|id| self.visible(id)) && self.active()
        })?;
        self.engine.0.widgets.changes.notify();
        Ok(())
    }

    fn next_version(&self) -> Result<String, String> {
        let mut ms = Timestamp::now().as_millisecond();
        if let Some(latest) = self.widgets.iter().map(|w| &w.updated_at).max() {
            let previous = latest.parse::<Timestamp>().map_err(|_| UNREADABLE)?;
            ms = ms.max(previous.as_millisecond() + 1);
        }
        let stamp = Timestamp::from_millisecond(ms).map_err(|_| UNREADABLE)?;
        Ok(format!("{stamp:.3}"))
    }

    fn set(
        mut self,
        thread: &str,
        input: content::Input,
        task_allowed: impl Fn(&str) -> bool,
        current: impl FnOnce() -> bool,
    ) -> Result<Value, String> {
        if !self.visible(thread) {
            return Err(OFFLINE.into());
        }
        if !input.tasks().all(task_allowed) {
            return Err("Choose a scheduled task from this project.".into());
        }
        let now = self.next_version()?;
        let previous = if let Some(id) = input.id {
            let index = self.find(&id).ok_or(MISSING)?;
            Some(self.widgets.remove(index))
        } else {
            if self.widgets.len() >= MAX_WIDGETS {
                return Err(
                    "There are already 50 Home Screen widgets. Update or delete one.".into(),
                );
            }
            None
        };
        let widget = Widget {
            id: previous
                .as_ref()
                .map(|old| old.id.clone())
                .unwrap_or_else(|| format!("home-widget:{}", Uuid::new_v4())),
            thread_id: thread.to_owned(),
            title: input.title,
            elements: input.elements,
            created_at: previous
                .as_ref()
                .map_or_else(|| now.clone(), |old| old.created_at.clone()),
            updated_at: now,
        };
        let result = json!(widget);
        self.widgets.push(widget);
        let old_writer = previous
            .as_ref()
            .map_or(thread, |old| old.thread_id.as_str());
        self.save(&[old_writer, thread], current)?;
        Ok(result)
    }

    fn delete(mut self, id: &str, current: impl FnOnce() -> bool) -> Result<Value, String> {
        let index = self.find(id).ok_or(MISSING)?;
        let removed = self.widgets.remove(index);
        self.save(&[&removed.thread_id], current)?;
        Ok(json!({"id":id}))
    }
}

impl Engine {
    fn widget_project(&self, project: &str) -> Result<Project<'_>, String> {
        let root = self
            .0
            .archive
            .as_ref()
            .and_then(Archive::writable_root)
            .filter(|_| self.0.linked.is_none())
            .ok_or(OFFLINE)?;
        let guard = lock(&self.0.widgets.writing);
        if !self.service_ready(project) {
            return Err(OFFLINE.into());
        }
        let space = {
            let lists = lock(&self.0.lists);
            let mut matches = lists.spaces.iter().filter(|space| space.id() == project);
            let space = matches.next().ok_or(OFFLINE)?;
            if matches.next().is_some() {
                return Err(OFFLINE.into());
            }
            space.clone()
        };
        let (file, widgets) = disk::File::load(root, space.id())?;
        Ok(Project {
            _guard: guard,
            engine: self,
            space,
            file,
            widgets,
        })
    }

    /// Subscribe before reading the initial list. One pending signal covers all changes.
    pub fn watch_home_widgets(&self) -> async_channel::Receiver<()> {
        self.0.widgets.changes.subscribe()
    }

    pub fn home_widgets(&self, project: &str) -> Result<Value, String> {
        let mut scope = self.widget_project(project)?;
        for widget in &mut scope.widgets {
            // A stricter privacy filter must not hide unrelated widgets or
            // overwrite an older title on disk.
            if !globe_core::portable::shareable_text(&widget.title) {
                widget.title = "Private widget".to_owned();
            }
            widget.elements.retain_mut(content::element);
        }
        scope
            .widgets
            .sort_by(|a, b| b.updated_at.cmp(&a.updated_at));
        let widgets: Vec<_> = scope
            .widgets
            .iter()
            .filter(|w| scope.visible(&w.thread_id))
            .collect();
        if !scope.active() {
            return Err(OFFLINE.into());
        }
        Ok(json!({"widgets":widgets}))
    }

    // Keep the widget from being replaced or deleted until the scheduler
    // records the manual run. Release before talking to the provider.
    pub(super) fn widget_task_guard(
        &self,
        project: &str,
        task_id: &str,
    ) -> Option<MutexGuard<'_, ()>> {
        let mut scope = self.widget_project(project).ok()?;
        let widgets = std::mem::take(&mut scope.widgets);
        let found = widgets.into_iter().any(|mut widget| {
            let named = content::task_ids(&widget.elements).any(|id| id == task_id);
            named
                && widget.elements.iter_mut().all(content::element)
                && scope.visible(&widget.thread_id)
        });
        (found && scope.active()).then_some(scope._guard)
    }

    #[cfg(feature = "test-support")]
    pub fn set_home_widget(
        &self,
        project: &str,
        thread: &str,
        input: Value,
    ) -> Result<Value, String> {
        self.set_home_widget_if(project, thread, input, || true)
    }

    pub(super) fn set_home_widget_if(
        &self,
        project: &str,
        thread: &str,
        input: Value,
        current: impl FnOnce() -> bool,
    ) -> Result<Value, String> {
        let input = content::parse(input)?;
        self.widget_project(project)?.set(
            thread,
            input,
            |task| {
                self.project_schedules(project, Some(task))
                    .is_ok_and(|tasks| !tasks.is_empty())
            },
            current,
        )
    }

    pub fn delete_home_widget(&self, project: &str, id: &str) -> Result<Value, String> {
        self.delete_home_widget_if(project, id, || true)
    }

    pub fn edit_home_widget(&self, project: &str, input: Value) -> Result<Value, String> {
        let edits = edits::Edits::parse(input)?;
        let mut scope = self.widget_project(project)?;
        let Some(index) = scope.find(&edits.id) else {
            return Ok(json!({"applied":0}));
        };
        let applied = edits.apply(&mut scope.widgets[index])?;
        if applied == 0 {
            return Ok(json!({"applied":0}));
        }
        let updated_at = scope.next_version()?;
        scope.widgets[index].updated_at.clone_from(&updated_at);
        scope.save(&[&scope.widgets[index].thread_id], || true)?;
        Ok(json!({"applied":applied,"updatedAt":updated_at}))
    }

    pub(super) fn delete_home_widget_if(
        &self,
        project: &str,
        id: &str,
        current: impl FnOnce() -> bool,
    ) -> Result<Value, String> {
        self.widget_project(project)?.delete(id, current)
    }
}
