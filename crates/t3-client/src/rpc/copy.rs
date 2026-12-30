use super::{Call, MAX_IN_FLIGHT, Worker};
use crate::{Error, Event};
use globe_core::{
    policy::{self, Capability},
    portable::ThreadCopy,
};
use serde_json::{Value, json};
use uuid::Uuid;

impl Worker<'_> {
    fn copy_allowed(&self, environment: &str, project: &str) -> Result<(), Error> {
        if !self.session.can_operate
            || policy::current()
                .require(Capability::LinkedEnvironments)
                .is_err()
        {
            return Err(Error::PermissionDenied);
        }
        if self.session.environment_id != environment {
            return Err(Error::EnvironmentChanged);
        }
        if !self.session.threads.portable_copy {
            return Err(Error::Unsupported);
        }
        if !self
            .shell
            .view
            .projects
            .iter()
            .any(|p| p.id == project && p.archived_at.is_none())
        {
            return Err(Error::StaleSelection);
        }
        if self.pending.len() >= MAX_IN_FLIGHT
            || self
                .pending
                .values()
                .any(|p| matches!(p.call, Call::CopyThread(_) | Call::ReviewCopy(_)))
        {
            return Err(Error::Busy);
        }
        Ok(())
    }

    pub(super) fn review_copy(
        &mut self,
        environment: String,
        project: String,
        thread: String,
    ) -> Result<(), Error> {
        if let Err(error) = self.copy_allowed(&environment, &project) {
            return self.publish(Event::CopyReview(Err(error)));
        }
        if self.selected() != Some(thread.as_str())
            || !self.shell.view.threads.iter().any(|row| {
                row.id == thread && row.project_id == project && row.active_run_id.is_none()
            })
        {
            return self.publish(Event::CopyReview(Err(Error::StaleSelection)));
        }
        let body = json!({"environmentId":environment,"projectId":project,"threadId":thread});
        self.request(Call::ReviewCopy(thread), body)
    }

    pub(super) fn copy_reviewed(&self, id: String, mut value: Value) -> Result<(), Error> {
        let result = if value["threadId"] != id || self.selected() != Some(id.as_str()) {
            Err(Error::StaleSelection)
        } else {
            crate::projection::decode::<ThreadCopy>(value["copy"].take()).and_then(|copy| {
                let total = copy
                    .turns
                    .len()
                    .checked_add(copy.omitted)
                    .ok_or(Error::Protocol)?;
                let checked = ThreadCopy::select(&id, total, copy.turns.iter().cloned())
                    .ok_or(Error::Protocol)?;
                (checked == copy).then_some(checked).ok_or(Error::Protocol)
            })
        };
        self.publish(Event::CopyReview(result))
    }

    pub(super) fn copy_thread(
        &mut self,
        environment: String,
        project: String,
        copy: ThreadCopy,
    ) -> Result<(), Error> {
        if let Err(error) = self.copy_allowed(&environment, &project) {
            return self.publish(Event::Copied(Err(error)));
        }
        let Some(id) = copy.copy_id(&project) else {
            return self.publish(Event::Copied(Err(Error::InvalidCommand)));
        };
        self.request(
            Call::CopyThread(id),
            json!({"environmentId":environment, "projectId":project, "copy":copy}),
        )
    }

    pub(super) fn copied(&self, id: String, value: Value) -> Result<(), Error> {
        let result = value["threadId"]
            .as_str()
            .filter(|thread| {
                value["copyId"] == id
                    && Uuid::try_parse(thread)
                        .is_ok_and(|u| !u.is_nil() && u.to_string() == *thread)
            })
            .map(str::to_owned)
            .ok_or(Error::Uncertain);
        self.publish(Event::Copied(result))
    }
}
