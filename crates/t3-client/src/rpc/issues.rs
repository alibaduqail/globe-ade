use super::{Call, MAX_IN_FLIGHT, Worker, decode, uncertain_delivery};
use crate::{Error, Event, Project, Shell};
use globe_core::git::issues::{
    browse::{self, Items, Page, Query, Request, Summary},
    remote,
};
use serde_json::{Value, json};
use std::sync::Arc;
use uuid::Uuid;

impl Shell {
    pub fn issue_project(&self) -> Option<&Project> {
        let [project] = self.projects.as_slice() else {
            return None;
        };
        (project.archived_at.is_none() && !project.id.is_empty()).then_some(project.as_ref())
    }
}

impl Worker<'_> {
    fn issue_access(&self, project_id: &str) -> Result<(), Error> {
        if !self.session.can_read_issues {
            return Err(Error::PermissionDenied);
        }
        if self
            .shell
            .view
            .issue_project()
            .is_none_or(|p| p.id != project_id)
        {
            return Err(Error::StaleSelection);
        }
        Ok(())
    }

    fn check_issue_request(&self, project_id: &str, valid: bool) -> Result<(), Error> {
        self.issue_access(project_id)?;
        if !valid {
            return Err(Error::InvalidCommand);
        }
        if self.pending.len() >= MAX_IN_FLIGHT {
            return Err(Error::Busy);
        }
        Ok(())
    }

    pub(super) fn issues(&mut self, request_id: Uuid, query: Query) -> Result<(), Error> {
        if let Err(error) = self.check_issue_request(&query.project_id, query.valid()) {
            return self.publish(Event::Issues {
                request_id,
                result: Err(error),
            });
        }
        let payload = json!(query);
        self.request(Call::Issues(request_id, query), payload)
    }

    pub(super) fn issues_received(
        &self,
        request_id: Uuid,
        query: Query,
        value: Value,
    ) -> Result<(), Error> {
        let result = self.issue_access(&query.project_id).and_then(|()| {
            let page: Page = decode(value)?;
            if page.project_id != query.project_id
                || page.page != query.page
                || page.more && page.page == 10_000
                || !matches_request(&query.request, &page.items)
            {
                return Err(Error::Protocol);
            }
            Ok(Arc::new(page))
        });
        self.publish(Event::Issues { request_id, result })
    }

    pub(super) fn issue_change(
        &mut self,
        request_id: Uuid,
        request: remote::Request,
    ) -> Result<(), Error> {
        let access = if self.session.can_edit_issues {
            self.check_issue_request(request.project_id(), request.valid())
        } else {
            Err(Error::PermissionDenied)
        };
        if let Err(error) = access {
            return self.publish(Event::IssueChange {
                request_id,
                result: Err(error),
            });
        }
        let payload = json!(request);
        self.request(Call::IssueChange(request_id, request), payload)
    }

    pub(super) fn issue_change_received(
        &self,
        request_id: Uuid,
        request: &remote::Request,
        value: Value,
    ) -> Result<(), Error> {
        let result = self.issue_access(request.project_id()).and_then(|()| {
            let reply: remote::Reply = decode(value)?;
            if !reply.matches(request) {
                return Err(Error::Protocol);
            }
            Ok(Arc::new(reply))
        });
        let result = result.map_err(|error| match request {
            remote::Request::Review { .. } => error,
            remote::Request::Publish { .. } => Error::Uncertain,
        });
        self.publish(Event::IssueChange { request_id, result })
    }
}

pub(super) fn change_failure(request: &remote::Request, cause: &[Value]) -> Error {
    if matches!(request, remote::Request::Publish { .. })
        && (cause.is_empty()
            || cause.iter().any(|reason| {
                let error = &reason["error"];
                uncertain_delivery(reason)
                    || !error["_tag"].is_string()
                    || error["orbitFailure"] == "unknown"
                    || error["status"] == "unknown"
            }))
    {
        return Error::Uncertain;
    }
    Error::Rejected
}

fn matches_request(request: &Request, items: &Items) -> bool {
    let valid = |issue: &Summary| {
        (1..=i32::MAX as u64).contains(&issue.number)
            && !issue.title.trim().is_empty()
            && issue.title.len() <= 4096
            && issue.author.as_ref().is_none_or(|name| name.len() <= 320)
    };
    match (request, items) {
        (Request::List { .. }, Items::List(rows)) => {
            rows.len() <= browse::PAGE_SIZE && rows.iter().all(valid)
        }
        (
            Request::Read { number },
            Items::Read {
                issue,
                body,
                comments,
                ..
            },
        ) => {
            *number == issue.number
                && valid(issue)
                && body.len() <= browse::BODY_LIMIT
                && comments.len() <= 20
                && comments.iter().all(|row| {
                    row.body.len() <= browse::COMMENT_LIMIT
                        && row.created_at.len() <= 60
                        && row.author.as_ref().is_none_or(|name| name.len() <= 320)
                })
        }
        _ => false,
    }
}
