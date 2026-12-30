use super::{Project, Space, content};
use crate::engine::{
    Rejection, SupervisedId, ThreadHandle,
    cli::schedules::Destination,
    cli::widgets::{OutsideChange, PLACEMENT, display_element},
};
use globe_core::portable::shareable_text;
use serde_json::{Value, json};

impl Project<'_> {
    // Compare under the same store lock as the save, including changes synced from a phone.
    fn check_version(
        &mut self,
        owner: &str,
        id: &str,
        expected: &str,
        interactive: bool,
    ) -> Result<(), Rejection> {
        let widget = self
            .widgets
            .iter_mut()
            .find(|w| w.id == id && w.thread_id == owner)
            .ok_or(Rejection::NotFound)?;
        if widget.updated_at != expected {
            return Err(Rejection::SettingsChanged);
        }
        // A list can omit old private content. Never replace or remove it from a partial view.
        if !shareable_text(&widget.title)
            || !widget
                .elements
                .iter_mut()
                .all(|e| (interactive || display_element(&e["type"])) && content::element(e))
        {
            return Err(Rejection::NotFound);
        }
        Ok(())
    }
}

impl ThreadHandle {
    pub fn permits_outside_widget(&self, space: &Space, interactive_owner: Option<&str>) -> bool {
        if !self.permits_outside_changes(space, None) {
            return false;
        }
        let Some(owner) = interactive_owner else {
            return true;
        };
        // Only the original launch can confer ownership. Follow-ups and forks cannot.
        self.read_open(|thread| {
            let record = thread.record();
            record.parent().is_none()
                && record.deliveries.first().is_some_and(|delivery| {
                    !delivery.cancelled
                        && SupervisedId::from_delivery(&delivery.id).is_some_and(|launch| {
                            launch.launch
                                && launch.project == space.id()
                                && launch.launched_by.as_deref() == Some(owner)
                                && (launch.message.is_none() || delivery.turn.is_some())
                        })
                })
        }) == Some(true)
    }

    pub fn change_supervised_widget(
        &self,
        space: &Space,
        change: OutsideChange,
        interactive_owner: Option<&str>,
        authorized: impl Fn() -> bool,
    ) -> Result<Value, Rejection> {
        let interactive = interactive_owner.is_some();
        let current = || authorized() && self.permits_outside_widget(space, interactive_owner);
        if !current() {
            return Err(Rejection::NotFound);
        }
        let mut scope = self
            .engine
            .widget_project(&space.id())
            .map_err(Rejection::Failed)?;
        if scope.space != *space {
            return Err(Rejection::NotFound);
        }
        match change {
            OutsideChange::Set {
                input,
                expected_updated_at,
            } => {
                let input = content::parse(input).map_err(Rejection::Invalid)?;
                if !interactive && !input.elements.iter().all(|e| display_element(&e["type"])) {
                    return Err(Rejection::Invalid("Use display elements only."));
                }
                match (input.id.as_deref(), expected_updated_at) {
                    (Some(id), Some(expected)) => {
                        scope.check_version(self.id(), id, &expected, interactive)?
                    }
                    (None, None) => {}
                    _ => {
                        return Err(Rejection::Invalid(
                            "Supply id and expectedUpdatedAt together.",
                        ));
                    }
                }
                let task_allowed = |task: &str| {
                    self.engine
                        .widget_task(&space.id(), task)
                        .is_ok_and(|task| match task.spec.destination {
                            Destination::Thread { thread } => thread == self.id(),
                            Destination::New { .. } => true,
                        })
                };
                let widget = scope
                    .set(self.id(), input, task_allowed, current)
                    .map_err(Rejection::Failed)?;
                Ok(json!({"widget":widget, "placement":PLACEMENT}))
            }
            OutsideChange::Delete {
                id,
                expected_updated_at,
            } => {
                scope.check_version(self.id(), &id, &expected_updated_at, interactive)?;
                scope.delete(&id, current).map_err(Rejection::Failed)
            }
        }
    }
}
