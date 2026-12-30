use super::{Server, Shell};
use globe_core::portable::ThreadCopy;
use globe_engine::engine::{Accepted, Rejection, Space};
use gpui::{prelude::*, *};
use t3_client::{Command, Error};

#[derive(Clone, PartialEq)]
pub(super) enum Owner {
    Paired(Entity<Server>, String),
    Local(Box<Space>),
}

#[derive(Clone, PartialEq)]
pub(super) struct Destination {
    pub(super) owner: Owner,
    pub(super) environment: String,
    pub(super) label: String,
    pub(super) root: String,
}

impl Shell {
    pub(super) fn destinations(&self, cx: &App) -> Vec<Destination> {
        let mut choices = Vec::new();
        let source = self.server_view();
        let from = source
            .as_ref()
            .and_then(|server| server.read(cx).config.as_ref())
            .map(|config| &config.environment_id);
        for server in self.servers.view.iter().chain(&self.servers.others) {
            let current = server.read(cx);
            let (Some(config), Some(shell)) = (&current.config, &current.shell) else {
                continue;
            };
            if Some(&config.environment_id) == from
                || !config.threads.portable_copy
                || !current.can_operate()
                || !current.prompt_ready()
                || current.copy_reply.is_some()
                || current.copy_review.is_some()
            {
                continue;
            }
            for project in shell
                .projects
                .iter()
                .filter(|project| project.archived_at.is_none())
            {
                choices.push(Destination {
                    owner: Owner::Paired(server.clone(), project.id.clone()),
                    environment: config.environment_id.clone(),
                    label: format!("{} · {}", config.label, project.title),
                    root: project.workspace_root.clone(),
                });
            }
        }
        if source.is_some() {
            for space in self.engine.spaces() {
                if !self.engine.accepts_copy(&space)
                    || !self.spaces.iter().any(|s| s.project.root == space.root)
                {
                    continue;
                }
                choices.push(Destination {
                    environment: "Local".into(),
                    label: space.name.clone(),
                    root: space.root.display().to_string(),
                    owner: Owner::Local(Box::new(space)),
                });
            }
        }
        choices
    }
}

impl Destination {
    pub(super) fn save(
        &self,
        shell: &Shell,
        copy: ThreadCopy,
        cx: &mut Context<Shell>,
    ) -> Task<Result<String, Error>> {
        match &self.owner {
            Owner::Local(space) => {
                let engine = shell.engine.clone();
                let space = space.clone();
                cx.background_spawn(async move {
                    match engine.import_copy(&space, copy).recv().await {
                        Ok(Ok(Accepted::ThreadStarted(id))) => Ok(id),
                        Ok(Err(Rejection::OutcomeUnknown)) | Err(_) => Err(Error::Uncertain),
                        _ => Err(Error::Rejected),
                    }
                })
            }
            Owner::Paired(server, project) => {
                let command = Command::CopyThread {
                    environment_id: self.environment.clone(),
                    project_id: project.clone(),
                    copy,
                };
                let (reply, result) = async_channel::bounded(1);
                let sent = server.update(cx, |s, _| {
                    if !s.send(command) {
                        return false;
                    }
                    s.copy_reply = Some(reply);
                    true
                });
                if !sent {
                    return Task::ready(Err(Error::Closed));
                }
                cx.background_spawn(
                    async move { result.recv().await.unwrap_or(Err(Error::Uncertain)) },
                )
            }
        }
    }
}
