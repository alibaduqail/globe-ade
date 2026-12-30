//! An agent can describe a field. Only the private desktop card can fill it.
mod form;
mod one_password;
mod providers;
#[cfg(test)]
mod tests;
mod view;

use super::Shell;
use crate::ui::{self, button};
use form::{Entry, Form};
use globe_core::runtime::{InteractionMode, Permissions};
use globe_engine::engine::{
    Engine,
    cli::secrets::{Delivery, Grant, MAX_SECRET_BYTES, Request, Scope, Secret, cleanup},
    space_id,
};
use gpui::{prelude::*, *};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Secrets {
    pending: Option<Pending>,
    grants: Vec<Issued>,
    swept: bool,
    providers: providers::Manager,
}

struct Pending {
    id: String,
    scope: Scope,
    origin: String,
    request: Request,
    deadline: Instant,
    closes_at: String,
    _timeout: Task<()>,
    stage: Stage,
}

enum Stage {
    Offered,
    Editing(Form),
    Saving { _job: Task<()> },
}

struct Issued {
    id: String,
    label: String,
    origin: String,
    expires_at: String,
    grant: Grant,
    _expiry: Task<()>,
}

fn deadline_label(after: Duration) -> String {
    jiff::Zoned::now()
        .saturating_add(after)
        .strftime("%-I:%M:%S %p")
        .to_string()
}

impl Secrets {
    pub(super) fn has_request(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn clear(&mut self) {
        self.pending = None;
        self.grants.clear();
        self.cancel_provider_edit();
    }
}

fn scope(engine: &Engine, thread: &str) -> Option<Scope> {
    engine.thread(thread)?.read(|t| {
        let record = t.record();
        if !t.open()
            || t.stopping()
            || t.session_lost()
            || !record.session.turn_open()
            || record.permissions == Permissions::Plan
            || record.interaction == InteractionMode::Plan
        {
            return None;
        }
        Some(Scope {
            project: space_id(&record.project),
            thread: record.id.clone(),
            agent: t.agent()?,
            turn: record.turn_count(),
        })
    })
}

impl Shell {
    pub(super) fn request_secret(
        &mut self,
        id: String,
        thread: String,
        request: Request,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_secrets(cx);
        if let Err(error) = request.validate() {
            self.engine.answer_desktop_tool(id, Err(error));
            return;
        }
        let Some(owner) = scope(&self.engine, &thread) else {
            self.engine
                .answer_desktop_tool(id, Ok(json!({"status":"cancelled"})));
            return;
        };
        let origin = self
            .spaces
            .iter()
            .find(|s| space_id(&s.project.root) == owner.project)
            .and_then(|s| {
                let chat = s.threads.iter().find(|c| c.read(cx).id() == thread)?;
                let summary = chat.read(cx).summary();
                let origin = format!(
                    "{} · {} · {}",
                    s.project.name(),
                    summary.model.provider.name(),
                    summary.title
                );
                Some(globe_core::readable::visible(&origin).replace(['\n', '\t'], " "))
            });
        let Some(origin) = origin else {
            self.engine
                .answer_desktop_tool(id, Ok(json!({"status":"cancelled"})));
            return;
        };
        if let Some(reply) = self
            .secrets
            .grants
            .iter()
            .find_map(|issued| issued.grant.retry(&owner, &request, Instant::now()))
        {
            self.engine.answer_desktop_tool(id, reply);
            return;
        }
        if self.secrets.pending.is_some() || self.secrets.grants.len() >= 8 {
            self.engine.answer_desktop_tool(
                id,
                Err("Finish the pending private request or revoke an existing grant first.".into()),
            );
            return;
        }
        let timeout = request.timeout();
        let ticket = id.clone();
        self.secrets.pending = Some(Pending {
            id,
            scope: owner,
            origin,
            request,
            deadline: Instant::now() + timeout,
            closes_at: deadline_label(timeout),
            stage: Stage::Offered,
            _timeout: cx.spawn(async move |this, cx| {
                cx.background_executor().timer(timeout).await;
                let _ = this.update(cx, |s, cx| s.end_secret(&ticket, "timed_out", cx));
            }),
        });
        cx.notify();
    }

    fn end_secret(&mut self, id: &str, status: &'static str, cx: &mut Context<Self>) {
        if let Some(p) = self.secrets.pending.take_if(|p| p.id == id) {
            self.engine
                .answer_desktop_tool(p.id, Ok(json!({"status":status})));
            cx.notify();
        }
    }

    pub(super) fn cancel_secret(&mut self, id: &str, cx: &mut Context<Self>) {
        self.end_secret(id, "cancelled", cx);
        self.secrets.grants.retain(|entry| entry.id != id);
        cx.notify();
    }

    pub(super) fn refresh_secrets(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let live = |owner: &Scope| {
            scope(&self.engine, &owner.thread).as_ref() == Some(owner)
                && self.spaces.iter().any(|s| {
                    space_id(&s.project.root) == owner.project
                        && s.threads
                            .iter()
                            .any(|chat| chat.read(cx).id() == owner.thread)
                })
        };
        let previous = self.secrets.grants.len();
        self.secrets
            .grants
            .retain(|entry| now < entry.grant.expires() && live(entry.grant.scope()));
        if let Some(p) = &self.secrets.pending
            && (now >= p.deadline || !live(&p.scope))
        {
            let status = if now >= p.deadline {
                "timed_out"
            } else {
                "cancelled"
            };
            self.end_secret(&p.id.clone(), status, cx);
        } else if previous != self.secrets.grants.len() {
            cx.notify();
        }
    }

    pub(super) fn consume_pairing_secret(
        &mut self,
        thread: &str,
        secret_ref: &str,
        cx: &mut Context<Self>,
    ) -> Result<Secret, String> {
        self.refresh_secrets(cx);
        if let Some(owner) = scope(&self.engine, thread)
            && self.active_secret_thread(&owner, cx)
            && let Some((index, code)) =
                self.secrets
                    .grants
                    .iter_mut()
                    .enumerate()
                    .find_map(|(i, entry)| {
                        entry
                            .grant
                            .take_pairing(&owner, secret_ref, Instant::now())
                            .map(|code| (i, code))
                    })
        {
            self.secrets.grants.swap_remove(index);
            cx.notify();
            return Ok(code);
        }
        Err("This pairing code is unavailable in the current thread or has expired.".into())
    }

    fn active_secret_thread(&self, owner: &Scope, cx: &App) -> bool {
        self.server_view().is_none()
            && self.spaces.get(self.active).is_some_and(|space| {
                space_id(&space.project.root) == owner.project
                    && space
                        .threads
                        .get(space.selected)
                        .is_some_and(|chat| chat.read(cx).id() == owner.thread)
            })
    }

    fn review_secret(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_secrets(cx);
        let Some(p) = self
            .secrets
            .pending
            .as_ref()
            .filter(|p| p.id == id && matches!(p.stage, Stage::Offered))
        else {
            return;
        };
        if !self.active_secret_thread(&p.scope, cx) {
            self.open_told(p.scope.thread.clone(), window, cx);
        }
        let Some(p) = &self.secrets.pending else {
            return;
        };
        if !self.active_secret_thread(&p.scope, cx) || self.panel.is_some() {
            return;
        }
        if let Some(p) = &mut self.secrets.pending {
            p.stage = Stage::Editing(Form::new(&p.request, window, cx));
            cx.notify();
        }
    }

    fn save_secret(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.refresh_secrets(cx);
        let Some(p) = self.secrets.pending.as_ref().filter(|p| p.id == id) else {
            return;
        };
        if !self.active_secret_thread(&p.scope, cx) {
            self.end_secret(id, "cancelled", cx);
            return;
        }
        let Some(p) = &mut self.secrets.pending else {
            return;
        };
        let Stage::Editing(form) = &mut p.stage else {
            return;
        };
        if form.blocked(&p.request, cx).is_some() {
            return;
        }
        let folder = if form.allow_files {
            let Some(root) = self.preferences.as_deref().and_then(Path::parent) else {
                form.error = Some("The local Globe profile is unavailable.".into());
                cx.notify();
                return;
            };
            Some(root.to_owned())
        } else {
            None
        };
        let values = std::mem::take(&mut form.fields)
            .into_iter()
            .map(|entry| entry.take(cx))
            .collect();
        let request = p.request.clone();
        let owner = p.scope.clone();
        let ticket = id.to_owned();
        let deadline = p.deadline;
        window.focus(&self.focus, cx);
        p.stage = Stage::Saving {
            _job: cx.spawn_in(window, async move |this, cx| {
                let result = cx
                    .background_spawn(async move {
                        if Instant::now() >= deadline {
                            return Err("This request has expired.".to_owned());
                        }
                        request.approve(owner, values, folder.as_deref())
                    })
                    .await;
                let _ = this.update_in(cx, |s, w, cx| s.saved_secret(&ticket, result, w, cx));
            }),
        };
        cx.notify();
    }

    fn saved_secret(
        &mut self,
        id: &str,
        result: Result<(Grant, Value), String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_secrets(cx);
        let Some(p) = self
            .secrets
            .pending
            .as_ref()
            .filter(|p| p.id == id && matches!(p.stage, Stage::Saving { .. }))
        else {
            return;
        };
        if !self.active_secret_thread(&p.scope, cx) {
            self.end_secret(id, "cancelled", cx);
            return;
        }
        match result {
            Err(error) => {
                if let Some(p) = &mut self.secrets.pending {
                    let mut form = Form::new(&p.request, window, cx);
                    form.error = Some(error);
                    p.stage = Stage::Editing(form);
                }
            }
            Ok((grant, reply)) => {
                let ttl = grant.expires().saturating_duration_since(Instant::now());
                if ttl.is_zero() {
                    self.end_secret(id, "timed_out", cx);
                    return;
                }
                let Some(p) = self.secrets.pending.take() else {
                    return;
                };
                let ticket = p.id.clone();
                self.secrets.grants.push(Issued {
                    id: p.id.clone(),
                    label: p.request.label,
                    origin: p.origin,
                    expires_at: deadline_label(ttl),
                    grant,
                    _expiry: cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(ttl).await;
                        let _ = this.update(cx, |s, cx| s.cancel_secret(&ticket, cx));
                    }),
                });
                self.engine.answer_desktop_tool(p.id, Ok(reply));
            }
        }
        cx.notify();
    }
}
