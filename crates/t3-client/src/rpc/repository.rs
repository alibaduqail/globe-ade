use super::{Call, MAX_IN_FLIGHT, Worker};
use crate::{Checkout, CommitOutcome, Error, Event, GitStatus, IndexAction, RefQuery, git::Commit};
use serde_json::Value;
use std::sync::Arc;
use uuid::Uuid;

pub(super) struct Selection {
    pub checkout: Checkout,
    scope: Uuid,
    files: Uuid,
}

impl Worker<'_> {
    fn git_scope(&self) -> Option<Uuid> {
        self.git_selection
            .as_ref()
            .filter(|selection| selection.files == self.file_scope)
            .map(|selection| selection.scope)
    }

    fn select_git(&mut self, checkout: &Checkout) -> Uuid {
        let scope = Uuid::new_v4();
        self.git_selection = Some(Selection {
            checkout: checkout.clone(),
            scope,
            files: self.file_scope,
        });
        scope
    }

    fn check_read(&self, checkout: &Checkout) -> Result<(), Error> {
        if !self.session.can_read_git {
            Err(Error::Unsupported)
        } else if !checkout.git_current(&self.shell.view, self.selected()) {
            Err(Error::StaleSelection)
        } else if self.pending.len() >= MAX_IN_FLIGHT || self.git_busy() {
            Err(Error::Busy)
        } else {
            Ok(())
        }
    }

    pub(super) fn git_status(&mut self, checkout: Checkout) -> Result<(), Error> {
        if let Err(error) = self.check_read(&checkout) {
            return self.publish(Event::GitStatus {
                checkout,
                result: Err(error),
            });
        }
        let body = checkout.git_target();
        let scope = self.select_git(&checkout);
        self.request(Call::GitStatus(checkout, scope), body)
    }

    pub(super) fn list_refs(&mut self, request: RefQuery) -> Result<(), Error> {
        match self
            .check_read(&request.checkout)
            .and_then(|()| request.payload())
        {
            Ok(body) => {
                let scope = self
                    .git_scope()
                    .filter(|_| {
                        self.git_selection
                            .as_ref()
                            .is_some_and(|s| s.checkout == request.checkout)
                    })
                    .unwrap_or_else(|| self.select_git(&request.checkout));
                self.request(Call::ListRefs(request, scope), body)
            }
            Err(error) => self.publish(Event::Refs {
                request,
                result: Err(error),
            }),
        }
    }

    pub(super) fn refs_received(
        &self,
        request: RefQuery,
        scope: Uuid,
        reply: Result<Value, Error>,
    ) -> Result<(), Error> {
        let result = if Some(scope) != self.git_scope()
            || !request
                .checkout
                .git_current(&self.shell.view, self.selected())
        {
            Err(Error::StaleSelection)
        } else {
            reply.and_then(|value| request.page(value))
        };
        self.publish(Event::Refs { request, result })
    }

    pub(super) fn git_busy(&self) -> bool {
        self.pending.values().any(|p| match &p.call {
            Call::Commit(progress) => !progress.finished(),
            Call::CheckCommit(_) | Call::SaveFile(_) | Call::Index(..) => true,
            _ => false,
        })
    }

    pub(super) fn git_status_received(
        &self,
        checkout: Checkout,
        scope: Uuid,
        reply: Result<Value, Error>,
    ) -> Result<(), Error> {
        let result = if Some(scope) != self.git_scope()
            || !checkout.git_current(&self.shell.view, self.selected())
        {
            Err(Error::StaleSelection)
        } else {
            reply
                .and_then(|value| GitStatus::new(checkout.clone(), scope, value))
                .map(Arc::new)
        };
        self.publish(Event::GitStatus { checkout, result })
    }

    fn check_git(&self, status: &GitStatus) -> Result<(), Error> {
        if !self.session.can_write_git
            || status
                .checkout()
                .repository
                .as_ref()
                .is_some_and(|f| f.orbit_git_write == Some(false))
        {
            return Err(Error::PermissionDenied);
        }
        if !status.current(self.git_scope(), &self.shell.view, self.selected()) {
            return Err(Error::StaleSelection);
        }
        if self.pending.len() >= MAX_IN_FLIGHT || self.git_busy() {
            return Err(Error::Busy);
        }
        Ok(())
    }

    pub(super) fn check_commit(&mut self, request: Commit) -> Result<(), Error> {
        let checkout = request.status.checkout();
        if let Err(error) = self
            .check_git(&request.status)
            .and_then(|()| request.validate())
        {
            return self.publish(Event::Committed {
                checkout: checkout.clone(),
                result: Err(error),
            });
        }
        let body = checkout.git_target();
        self.request(Call::CheckCommit(request), body)
    }

    pub(super) fn commit_if_current(
        &mut self,
        request: Commit,
        reply: Result<Value, Error>,
    ) -> Result<(), Error> {
        let result = self.check_git(&request.status).and_then(|()| {
            self.file_scope = Uuid::new_v4();
            request.prepare(reply?)
        });
        match result {
            Err(error) => self.publish(Event::Committed {
                checkout: request.status.checkout().clone(),
                result: Err(error),
            }),
            Ok((progress, body)) => self.request(Call::Commit(progress), body),
        }
    }

    pub(super) fn index_action(
        &mut self,
        status: Arc<GitStatus>,
        action: IndexAction,
    ) -> Result<(), Error> {
        let request = self
            .check_git(&status)
            .and_then(|()| action.payload(&status));
        let body = match request {
            Ok(body) => body,
            Err(error) => return self.index_result(status, action, Err(error)),
        };
        if !matches!(action, IndexAction::Preview) {
            self.file_scope = Uuid::new_v4();
        }
        self.request(Call::Index(status, action), body)
    }

    pub(super) fn index_result(
        &mut self,
        status: Arc<GitStatus>,
        action: IndexAction,
        reply: Result<Value, Error>,
    ) -> Result<(), Error> {
        let checkout = status.checkout().clone();
        let result = match action {
            IndexAction::CommitStaged(_) => {
                return self.publish(Event::Committed {
                    checkout,
                    result: reply.and_then(|value| CommitOutcome::decode(&value)),
                });
            }
            IndexAction::Preview => reply.and_then(|value| {
                if !status.current(self.git_scope(), &self.shell.view, self.selected()) {
                    return Err(Error::StaleSelection);
                }
                status.with_preview(value).map(Arc::new)
            }),
            IndexAction::Stage(_) | IndexAction::Unstage(_) => match reply {
                Ok(value) if value["applied"] == true => return self.git_status(checkout),
                Ok(_) => Err(Error::Uncertain),
                Err(error) => Err(error),
            },
        };
        self.publish(Event::GitStatus { checkout, result })
    }
}
