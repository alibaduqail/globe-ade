use super::{Server, Shell};
use globe_core::{
    policy::{self, Capability},
    portable::ThreadCopy,
};
use gpui::{prelude::*, *};
use std::sync::Arc;
use t3_client::{Command, Error, ThreadSummary};

#[derive(Clone)]
pub(super) enum Source {
    Local(String),
    Paired {
        server: Entity<Server>,
        environment: String,
        row: Arc<ThreadSummary>,
    },
}

impl Source {
    pub(super) fn current(&self, shell: &Shell, cx: &App) -> bool {
        if policy::current()
            .require(Capability::LinkedEnvironments)
            .is_err()
        {
            return false;
        }
        match self {
            Self::Local(id) => {
                shell.server_view().is_none()
                    && shell
                        .spaces
                        .iter()
                        .any(|space| space.threads.iter().any(|chat| chat.read(cx).id() == id))
            }
            Self::Paired {
                server,
                environment,
                row,
            } => {
                let view = server.read(cx);
                shell.server_view().as_ref() == Some(server)
                    && view.can_operate()
                    && view.prompt_ready()
                    && view.copy_review.is_none()
                    && view.copy_reply.is_none()
                    && view.config.as_ref().is_some_and(|config| {
                        config.environment_id == *environment && config.threads.portable_copy
                    })
                    && view.summary() == Some(row.as_ref())
                    && row.active_run_id.is_none()
                    && view
                        .detail
                        .as_ref()
                        .is_some_and(|detail| detail.id == row.id)
            }
        }
    }

    pub(super) fn read(
        &self,
        shell: &Shell,
        cx: &mut Context<Shell>,
    ) -> Task<Result<ThreadCopy, String>> {
        const UNAVAILABLE: &str = "This thread is no longer available to copy.";
        if !self.current(shell, cx) {
            return Task::ready(Err(UNAVAILABLE.into()));
        }
        match self {
            Self::Local(id) => {
                let Some(handle) = shell.engine.thread(id) else {
                    return Task::ready(Err(UNAVAILABLE.into()));
                };
                let opened = handle.opened();
                cx.background_spawn(async move {
                    let _ = opened.recv().await;
                    handle
                        .read_open(|t| t.portable_copy())
                        .unwrap_or_else(|| Err(UNAVAILABLE.into()))
                })
            }
            Self::Paired {
                server,
                environment,
                row,
            } => {
                let (reply, result) = async_channel::bounded(1);
                server.update(cx, |s, _| {
                    if s.send(Command::ReviewCopy {
                        environment_id: environment.clone(),
                        project_id: row.project_id.clone(),
                        thread_id: row.id.clone(),
                    }) {
                        s.copy_review = Some(reply);
                    }
                });
                cx.background_spawn(async move {
                    result.recv().await.unwrap_or(Err(Error::Closed)).map_err(|error| match error {
                        Error::PermissionDenied => "Check your server access and the source thread’s history sharing choice.".into(),
                        Error::Rejected => "The source needs an idle conversation with completed text replies.".into(),
                        other => other.to_string(),
                    })
                })
            }
        }
    }
}
