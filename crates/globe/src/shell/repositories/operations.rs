use super::*;

#[derive(Clone, Copy)]
pub(super) enum Operation {
    Review,
    Branch,
    Actions,
    PullRequest,
}

impl Shell {
    fn repository_status(
        &self,
        path: &Path,
        revision: Serial,
        cx: &App,
    ) -> Option<RepositoryStatus> {
        if !self.repositories_current(revision, cx) || self.repositories.switching {
            return None;
        }
        self.repositories
            .listing
            .as_ref()?
            .entries
            .iter()
            .find(|entry| entry.path == path)?
            .status
            .as_ref()
            .ok()
            .cloned()
    }

    pub(super) fn repository_operation(
        &mut self,
        op: Operation,
        (path, revision): &(PathBuf, Serial),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(status) = self.repository_status(path, *revision, cx) else {
            return;
        };
        self.repositories.error = None;
        let space = &self.spaces[self.active];
        let chat = space.threads[space.selected].clone();
        let result = match op {
            Operation::Branch => {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("Local branch name")
                        .validate(|s, _| s.len() <= 1024)
                });
                cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
                .detach();
                input.focus_handle(cx).focus(window, cx);
                let id = input.entity_id();
                self.repositories.branch_names.clear();
                self.repositories.branch = Some((path.clone(), input));
                cx.spawn(async move |this, cx| {
                    let choices = cx
                        .background_spawn(async move { status.local_branches() })
                        .await;
                    let _ = this.update(cx, |s, cx| {
                        if s.repositories
                            .branch
                            .as_ref()
                            .is_some_and(|(_, field)| field.entity_id() == id)
                        {
                            match choices {
                                Ok(branches) => s.repositories.branch_names = branches,
                                Err(why) => s.repositories.error = Some(why),
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
                cx.notify();
                return;
            }
            Operation::Review => chat.update(cx, |c, cx| {
                c.review_repository(status.workspace, window, cx)
            }),
            Operation::Actions => chat.update(cx, |c, cx| {
                c.repository_actions(status.workspace, None, window, cx)
            }),
            Operation::PullRequest => chat.update(cx, |c, cx| {
                c.repository_pull_request(status.workspace, None, window, cx)
            }),
        };
        self.finish_repository_operation(result, window, cx);
    }

    pub(super) fn project_actions(
        &mut self,
        revision: Serial,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.repositories_current(revision, cx) || self.repositories.switching {
            return;
        }
        let Some((_, workspace)) = self.repositories.subject.clone() else {
            return;
        };
        let space = &self.spaces[self.active];
        let chat = space.threads[space.selected].clone();
        let result = chat.update(cx, |c, cx| {
            c.repository_actions(workspace, None, window, cx)
        });
        self.finish_repository_operation(result, window, cx);
    }

    fn finish_repository_operation(
        &mut self,
        result: Result<(), &'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(()) => {
                self.close_settings(window, cx);
                self.show(Page::Chat, window, cx);
            }
            Err(reason) => {
                self.repositories.error = Some(reason.into());
                cx.notify();
            }
        }
    }

    pub(super) fn switch_repository_branch(
        &mut self,
        create: bool,
        (id, name): &(EntityId, String),
        cx: &mut Context<Self>,
    ) {
        let Some((path, input)) = &self.repositories.branch else {
            return;
        };
        if input.entity_id() != *id || input.read(cx).value().trim() != name {
            return;
        }
        let revision = Serial(self.repositories.revision);
        let Some(status) = self.repository_status(path, revision, cx) else {
            return;
        };
        let space = &self.spaces[self.active];
        let chat = space.threads[space.selected].clone();
        if let Err(reason) = chat.read(cx).repository_ready(cx) {
            self.repositories.error = Some(reason.into());
            cx.notify();
            return;
        }
        for thread in &space.threads {
            let current = thread.read(cx);
            let blocked = current.can_leave_repository(path, cx).err().or_else(|| {
                (current.working_directory() == *path || thread == &chat)
                    .then(|| current.workspace_locked(cx))
                    .flatten()
            });
            if let Some(reason) = blocked {
                self.repositories.error = Some(reason.into());
                cx.notify();
                return;
            }
        }
        self.repositories.switching = true;
        self.repositories.error = None;
        cx.notify();
        let name = name.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { status.switch_branch(&name, create) })
                .await;
            let _ = this.update(cx, |s, cx| {
                s.repositories.switching = false;
                if result.is_ok() {
                    chat.update(cx, |chat, cx| chat.look_for_repository(cx));
                }
                if s.repositories_current(revision, cx) {
                    match result {
                        Ok(()) => s.open_repositories(cx),
                        Err(why) => s.repositories.error = Some(why),
                    }
                } else if s.panel == Some(Panel::Repositories) {
                    s.open_repositories(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
