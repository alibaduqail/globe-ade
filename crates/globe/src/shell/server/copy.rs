//! The user reviews a snapshot and explicitly chooses a project. Read it
//! again before sending to catch edits, revoked access and opt-outs.
mod destination;
mod source;
#[cfg(test)]
mod tests;
mod view;

use super::{Server, Shell, Target, environments::Navigate};
use crate::{
    chat::{Chat, State, Summary},
    press::Serial,
};
use destination::{Destination, Owner};
use globe_core::{
    policy::{self, Capability},
    portable::ThreadCopy,
};
use gpui::{prelude::*, *};
use source::Source;
use std::sync::Arc;
use t3_client::{Error, ThreadSummary};

pub(super) struct Review {
    focus: FocusHandle,
    stage: Stage,
}

enum Stage {
    Reading,
    Ready {
        source: Source,
        copy: ThreadCopy,
        destinations: Vec<Destination>,
    },
    Waiting,
    Saved(Destination, String),
    Problem(String),
}

impl Server {
    pub(super) fn copy_access(&mut self) {
        if self.link.is_none() {
            self.copy_reply = None;
            self.copy_review = None;
        } else if !self
            .config
            .as_ref()
            .is_some_and(|c| c.can_operate && c.threads.portable_copy)
        {
            // Leave the pending slot occupied until the old RPC drains.
            // An access change invalidates the user's earlier confirmation.
            if let Some(review) = &self.copy_review {
                let _ = review.try_send(Err(Error::PermissionDenied));
            }
            if let Some(reply) = &self.copy_reply {
                let _ = reply.try_send(Err(Error::Uncertain));
            }
        }
    }
}

impl Shell {
    pub(in crate::shell) fn reviewing_copy(&self) -> bool {
        self.servers.copy.is_some()
    }

    pub(in crate::shell) fn can_copy_thread(&self, summary: &Summary<'_>) -> bool {
        self.servers.view.is_some()
            && summary.open()
            && !summary.at_work
            && summary.queued == 0
            && matches!(
                summary.state,
                State::Done | State::Failed | State::CutOff | State::Stopped
            )
            && policy::current()
                .require(Capability::LinkedEnvironments)
                .is_ok()
    }

    pub(in crate::shell) fn review_copy(
        &mut self,
        chat: Entity<Chat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.begin_copy(Source::Local(chat.read(cx).id().to_owned()), window, cx);
    }

    pub(super) fn review_server_copy(
        &mut self,
        server: Entity<Server>,
        row: Arc<ThreadSummary>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(config) = server.read(cx).config.as_ref() else {
            return;
        };
        let environment = config.environment_id.clone();
        self.begin_copy(
            Source::Paired {
                server,
                environment,
                row,
            },
            window,
            cx,
        );
    }

    fn begin_copy(&mut self, source: Source, window: &mut Window, cx: &mut Context<Self>) {
        if self.overlaid()
            || self.question.is_some()
            || self.panel.is_some()
            || self.importing.is_some()
            || self.reviewing_prompt_link()
            || !source.current(self, cx)
        {
            return;
        }
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        self.servers.copy_revision += 1;
        let revision = self.servers.copy_revision;
        self.servers.copy = Some(Review {
            focus,
            stage: Stage::Reading,
        });
        cx.notify();
        let read = source.read(self, cx);
        cx.spawn_in(window, async move |this, cx| {
            let selected = read.await;
            let _ = this.update(cx, |s, cx| {
                let destinations = s.destinations(cx);
                let stage = match selected {
                    Err(message) => Stage::Problem(message),
                    Ok(_) if !source.current(s, cx) => Stage::Problem("The thread or your access changed. Review the copy again.".into()),
                    Ok(_) if destinations.is_empty() => Stage::Problem(
                        "No other project can accept this conversation. Open a local project or connect to a Rust server that allows you to start threads.".into(),
                    ),
                    Ok(copy) => Stage::Ready { source, copy, destinations },
                };
                s.copy_stage(revision, stage, cx);
            });
        }).detach();
    }

    fn copy_stage(&mut self, revision: usize, stage: Stage, cx: &mut Context<Self>) {
        if self.servers.copy_revision == revision
            && let Some(review) = self.servers.copy.as_mut()
        {
            review.stage = stage;
            cx.notify();
        }
    }

    fn send_copy(&mut self, key: &(Serial, Serial), window: &mut Window, cx: &mut Context<Self>) {
        let (Serial(revision), Serial(index)) = *key;
        let Some(Review {
            stage:
                Stage::Ready {
                    source,
                    copy,
                    destinations,
                },
            ..
        }) = &self.servers.copy
        else {
            return;
        };
        let Some(target) = destinations.get(index).cloned() else {
            return;
        };
        if revision != self.servers.copy_revision {
            return;
        }
        let (source, copy) = (source.clone(), copy.clone());
        let read = source.read(self, cx);
        self.copy_stage(revision, Stage::Reading, cx);
        cx.spawn_in(window, async move |this, cx| {
            let selected = read.await;
            let Ok(Some(save)) = this.update(cx, |s, cx| {
                if s.servers.copy_revision != revision || s.servers.copy.is_none() {
                    return None;
                }
                if !source.current(s, cx)
                    || selected.as_ref().ok() != Some(&copy)
                    || !s.destinations(cx).contains(&target)
                {
                    s.copy_stage(
                        revision,
                        Stage::Problem("The thread, your access or the destination changed. Review the copy again.".into()),
                        cx,
                    );
                    return None;
                }
                s.copy_stage(revision, Stage::Waiting, cx);
                Some(target.save(s, copy, cx))
            }) else { return; };
            let stage = match save.await {
                Ok(thread) => Stage::Saved(target, thread),
                Err(Error::Uncertain) => Stage::Problem("The project didn’t confirm the copy. Check the destination or retry the same conversation.".into()),
                Err(error) => Stage::Problem(error.to_string()),
            };
            let _ = this.update(cx, |s, cx| s.copy_stage(revision, stage, cx));
        }).detach();
    }

    fn dismiss_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.servers.copy = None;
        if let Some(server) = self.server_view() {
            server.update(cx, |s, cx| s.focus(window, cx));
        } else {
            self.focus_page(window, cx);
        }
        cx.notify();
    }

    fn open_copy(&mut self, revision: &Serial, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Review {
            stage: Stage::Saved(target, id),
            ..
        }) = &self.servers.copy
        else {
            return;
        };
        if self.servers.copy_revision != revision.0 {
            return;
        }
        if !self.destinations(cx).contains(target) {
            self.copy_stage(
                revision.0,
                Stage::Problem("The copy was saved. Reopen its project to see it.".into()),
                cx,
            );
            return;
        }
        match &target.owner {
            Owner::Local(space) => {
                let chat = self
                    .spaces
                    .iter()
                    .filter(|s| s.project.root == space.root)
                    .flat_map(|s| &s.threads)
                    .find(|chat| chat.read(cx).id() == id)
                    .cloned();
                let Some(chat) = chat else {
                    self.copy_stage(revision.0, Stage::Problem("The copy was saved. Open it from the project when it finishes syncing.".into()), cx);
                    return;
                };
                self.servers.copy = None;
                if self.server_view().is_some() {
                    self.switch_environment(window, cx);
                }
                self.open_thread(&chat, window, cx);
            }
            Owner::Paired(server, _) => {
                let (server, id) = (server.clone(), id.clone());
                self.servers.copy = None;
                if let Some(current) = self.servers.view.clone() {
                    server.update(cx, |s, cx| s.select(Target::Thread(id), window, cx));
                    if current == server {
                        self.switch_environment(window, cx);
                    } else {
                        self.navigate(current, &Navigate::Switch(server.entity_id()), window, cx);
                    }
                }
            }
        }
        cx.notify();
    }
}
