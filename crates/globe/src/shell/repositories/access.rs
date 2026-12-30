use super::{
    view::{column, hint, path_label, row},
    *,
};
use globe_core::runtime::repositories::{Approval, Roots, SharedRepository};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Audience {
    Agents,
    Server,
}

#[derive(Clone, Copy)]
enum Change {
    Agents,
    Share { write: bool },
    Revoke(Audience),
}

#[derive(Default)]
pub(super) struct Access {
    pub(super) authorized: Roots,
    pub(super) shared: Vec<SharedRepository>,
    confirm: Option<(PathBuf, Audience)>,
    pub(super) saving: bool,
}

impl Access {
    pub(super) fn editing(&self) -> bool {
        self.saving || self.confirm.is_some()
    }
}

impl Shell {
    pub(super) fn has_repository_approval(&self, path: &Path) -> bool {
        self.repositories.access.authorized.allows(path)
            || self.spaces[self.active]
                .project
                .profile
                .agent_repositories
                .iter()
                .any(|grant| grant.path() == path)
    }

    pub(super) fn repository_access(&self, index: usize, entry: &Entry, cx: &Context<Self>) -> Div {
        if self.repositories.access.saving {
            return row().child(hint("Saving access…"));
        }
        column()
            .child(self.agent_access(index, entry, cx))
            .child(self.server_access(index, entry, cx))
    }

    pub(super) fn shared_repository(&self, path: &Path) -> Option<&SharedRepository> {
        self.spaces[self.active]
            .project
            .profile
            .shared_repositories
            .iter()
            .find(|g| g.approval.path() == path)
    }

    fn server_access(&self, index: usize, entry: &Entry, cx: &Context<Self>) -> Div {
        let path = &entry.path;
        let target = (path.clone(), Serial(self.repositories.revision));
        let disabled = self.repositories.switching;
        if let Some(grant) = self.shared_repository(path) {
            let label = if !self.repositories.access.shared.contains(grant) {
                "Git sharing expired. Stop sharing before approving this folder again."
            } else if grant.write {
                "Server Git · Read and commit"
            } else {
                "Server Git · Read only"
            };
            return row().child(hint(label)).child(
                button(("repo-git-revoke", index), "Stop sharing Git")
                    .small()
                    .when(disabled, |b| b.off("Finishing changes…"))
                    .acts_on(target)
                    .on_click(cx.listener(|s, target, _, cx| {
                        s.change_repository_access(target, Change::Revoke(Audience::Server), cx)
                    })),
            );
        }
        if self.repositories.access.confirm.as_ref() == Some(&(path.clone(), Audience::Server)) {
            let mut choices = row();
            for (id, label, write) in [
                ("repo-git-read", "Read only", false),
                ("repo-git-write", "Allow Git changes", true),
            ] {
                choices = choices.child(
                    button((id, index), label)
                        .small()
                        .when(disabled || self.repositories.outdated, |b| {
                            b.off("Refresh the list first")
                        })
                        .acts_on(target.clone())
                        .on_click(cx.listener(move |s, target, _, cx| {
                            s.change_repository_access(target, Change::Share { write }, cx)
                        })),
                );
            }
            return column()
                .child(hint(format!("Share Git for {} with connected clients?", path_label(path))).whitespace_normal())
                .child(hint("Clients with Git access can see branches and changes. Allow Git changes also lets clients with write permission stage and commit. This applies to current and future connections.").whitespace_normal())
                .child(choices.child(button(("repo-git-cancel", index), "Cancel")
                    .quiet().small().acts_on(target)
                    .on_click(cx.listener(|s, _, _, cx| {
                        s.repositories.access.confirm = None;
                        cx.notify();
                    }))));
        }
        row()
            .child(hint("Server Git off"))
            .when(entry.status.is_ok(), |line| {
                line.child(
                    button(("repo-git-request", index), "Share Git…")
                        .small()
                        .quiet()
                        .when(disabled, |b| b.off("Finishing changes…"))
                        .acts_on(target)
                        .on_click(
                            cx.listener(|s, (path, revision): &(PathBuf, Serial), _, cx| {
                                if s.repositories_current(*revision, cx)
                                    && !s.repositories.access.saving
                                {
                                    s.repositories.access.confirm =
                                        Some((path.clone(), Audience::Server));
                                    s.repositories.error = None;
                                    cx.notify();
                                }
                            }),
                        ),
                )
            })
    }

    fn agent_access(&self, index: usize, entry: &Entry, cx: &Context<Self>) -> Div {
        let access = &self.repositories.access;
        let path = &entry.path;
        let target = (path.clone(), Serial(self.repositories.revision));
        let disabled = self.repositories.switching;
        if self.has_repository_approval(path) {
            let label = if access.authorized.allows(path) {
                "Agent access on for local prompts"
            } else {
                "Approval expired. Revoke it before approving this folder again."
            };
            return row().child(hint(label)).child(
                button(("repo-agent-revoke", index), "Revoke access")
                    .small()
                    .when(disabled, |b| b.off("Finishing changes…"))
                    .acts_on(target)
                    .on_click(cx.listener(|s, target, _, cx| {
                        s.change_repository_access(target, Change::Revoke(Audience::Agents), cx)
                    })),
            );
        }
        if access.confirm.as_ref() == Some(&(path.clone(), Audience::Agents)) {
            let project = &self.spaces[self.active].project.root;
            return column()
                .child(hint(format!("Let agents in {} work in {}?", path_label(project), path_label(path))).whitespace_normal())
                .child(hint("This applies to new prompts you send directly in the project folder. Claude receives the folder and Codex can write there in edit or auto mode. Running turns keep their existing access.").whitespace_normal())
                .child(row()
                    .child(button(("repo-agent-confirm", index), "Allow access").small()
                        .when(disabled || self.repositories.outdated, |b| b.off("Wait for changes or refresh the list"))
                        .acts_on(target.clone())
                        .on_click(cx.listener(|s, target, _, cx| s.change_repository_access(target, Change::Agents, cx))))
                    .child(button(("repo-agent-cancel", index), "Cancel").small().quiet()
                        .when(access.saving, |b| b.off("Saving…"))
                        .acts_on(target)
                        .on_click(cx.listener(|s, (_, revision): &(PathBuf, Serial), _, cx| {
                            if s.repositories_current(*revision, cx) && !s.repositories.access.saving {
                                s.repositories.access.confirm = None;
                                cx.notify();
                            }
                        }))));
        }
        row()
            .child(hint("Agent access off"))
            .when(entry.status.is_ok(), |line| {
                line.child(
                    button(("repo-agent-request", index), "Allow agents…")
                        .small()
                        .quiet()
                        .when(disabled, |b| b.off("Finishing changes…"))
                        .acts_on(target)
                        .on_click(
                            cx.listener(|s, (path, revision): &(PathBuf, Serial), _, cx| {
                                if s.repositories_current(*revision, cx)
                                    && !s.repositories.access.saving
                                {
                                    s.repositories.access.confirm =
                                        Some((path.clone(), Audience::Agents));
                                    s.repositories.error = None;
                                    cx.notify();
                                }
                            }),
                        ),
                )
            })
    }

    fn change_repository_access(
        &mut self,
        (path, revision): &(PathBuf, Serial),
        change: Change,
        cx: &mut Context<Self>,
    ) {
        if !self.repositories_current(*revision, cx)
            || self.repositories.switching
            || self.repositories.access.saving
            || !matches!(self.repositories.subject, Some((_, Workspace::Project(_))))
        {
            return;
        }
        let Some(store) = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .filter(|_| !self.unread.holds_the_only_copy() && self.welcome.is_none())
            .map(Path::to_owned)
        else {
            self.repositories.error = Some("Globe can’t save changes to this profile.".into());
            cx.notify();
            return;
        };
        let Some(entry) = self.repositories.listing.as_ref().and_then(|list| {
            list.entries
                .iter()
                .find(|e| e.source == Source::Added && e.path == *path)
        }) else {
            return;
        };
        let project = self.spaces[self.active].project.root.clone();
        let path = path.clone();
        let revision = *revision;
        if matches!(change, Change::Revoke(_)) {
            self.persist_repository_access(project, store, (path, revision), change, None, cx);
            return;
        }
        let audience = if matches!(change, Change::Agents) {
            Audience::Agents
        } else {
            Audience::Server
        };
        if self.repositories.outdated
            || self.repositories.access.confirm.as_ref() != Some(&(path.clone(), audience))
        {
            return;
        }
        let Ok(status) = &entry.status else { return };
        let workspace = status.workspace.clone();
        self.repositories.access.saving = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (project, grant) = cx.background_spawn(async move {
                let grant = Approval::new(&project, &workspace);
                (project, grant)
            }).await;
            let _ = this.update(cx, |s, cx| {
                if !s.repositories_current(revision, cx) { return; }
                s.repositories.access.saving = false;
                match grant {
                    Ok(approved) if !s.repositories.outdated && approved.path() == path => {
                        s.persist_repository_access(project, store, (path, revision), change, Some(approved), cx);
                    }
                    _ => {
                        s.repositories.error = Some("Refresh the list and choose a separate local checkout with no links or linked worktrees.".into());
                        cx.notify();
                    }
                }
            });
        }).detach();
    }

    fn persist_repository_access(
        &mut self,
        project: PathBuf,
        store: PathBuf,
        (path, revision): (PathBuf, Serial),
        change: Change,
        grant: Option<Approval>,
        cx: &mut Context<Self>,
    ) {
        let profile = &mut self.spaces[self.active].project.profile;
        if !profile.tracked_repositories.contains(&path) {
            return;
        }
        let allow = grant.is_some();
        let server = matches!(
            change,
            Change::Share { .. } | Change::Revoke(Audience::Server)
        );
        if server {
            profile
                .shared_repositories
                .retain(|g| g.approval.path() != path);
            if let (Some(pin), Change::Share { write }) = (grant, change) {
                profile
                    .shared_repositories
                    .push(SharedRepository::new(pin, write));
            }
        } else {
            profile.agent_repositories.retain(|g| g.path() != path);
            profile.agent_repositories.extend(grant);
        }
        self.repositories.access.saving = true;
        self.repositories.access.confirm = None;
        self.save();
        let flush = self.saver.flushed();
        let engine = self.engine.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            flush.await;
            let saved = cx
                .background_spawn(async move {
                    if server {
                        engine.repositories_changed(&project);
                        SharedRepository::read(&store, &project)
                            .iter()
                            .any(|g| g.approval.path() == path)
                            == allow
                    } else {
                        Roots::read(&store, &project).allows(&path) == allow
                    }
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if !s.repositories_current(revision, cx) {
                    return;
                }
                s.open_repositories(cx);
                if !saved {
                    s.repositories.error = Some(
                        "Couldn’t verify the change. Check your profile and the selected folder."
                            .into(),
                    );
                    cx.notify();
                }
            });
        })
        .detach();
    }
}
