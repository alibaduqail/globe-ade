//! Repositories of the active local thread. Server paths never enter this picker.
mod access;
mod actions;
mod discovery;
mod nested;
mod operations;
#[cfg(test)]
mod tests;
mod view;
mod watch;
mod worktrees;

use super::{Origin, Page, Panel, Shell};
use crate::{
    press::{Fixed, Serial},
    ui::{self, button},
};
use discovery::{Entry, Listing, MAX_REPOSITORIES, Source};
use globe_core::{
    git::{RepositoryStatus, Workspace},
    readable::visible,
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use operations::Operation;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(super) struct Repositories {
    subject: Option<(EntityId, Workspace)>,
    revision: usize,
    listing: Option<Listing>,
    reading: Option<Task<()>>,
    watching: Option<Task<()>>,
    outdated: bool,
    branch: Option<(PathBuf, Entity<InputState>)>,
    branch_names: Vec<String>,
    switching: bool,
    suggestions: Vec<PathBuf>,
    actions: Option<actions::Settings>,
    worktrees: bool,
    nested: Option<nested::Choices>,
    access: access::Access,
    error: Option<String>,
}

impl Shell {
    fn repository_subject(&self, cx: &App) -> Option<(EntityId, Workspace)> {
        let space = &self.spaces[self.active];
        if self.placeholder || space.origin != Origin::Project {
            return None;
        }
        let chat = &space.threads[space.selected];
        let thread = self.engine.thread(chat.read(cx).id())?;
        Some((chat.entity_id(), thread.read(|t| t.workspace())?))
    }

    fn repositories_current(&self, revision: Serial, cx: &App) -> bool {
        self.panel == Some(Panel::Repositories)
            && self.repositories.revision == revision.0
            && self.repositories.subject.is_some()
            && self.repositories.subject == self.repository_subject(cx)
    }

    pub(super) fn close_repositories(&mut self) {
        if self.panel == Some(Panel::Repositories) {
            self.repositories = Repositories {
                switching: self.repositories.switching,
                revision: self.repositories.revision.wrapping_add(1),
                ..Default::default()
            };
        }
    }

    pub(super) fn open_repositories(&mut self, cx: &mut Context<Self>) {
        if self.repositories.switching {
            self.repositories.error = Some("Finishing the branch change…".into());
            cx.notify();
            return;
        }
        let subject = self.repository_subject(cx);
        let revision = Serial(self.repositories.revision.wrapping_add(1));
        self.repositories = Repositories {
            revision: revision.0,
            subject: subject.clone(),
            ..Default::default()
        };
        let Some((_, workspace)) = subject else {
            self.repositories.error = Some("Open a local project to see its repositories.".into());
            cx.notify();
            return;
        };
        let tracked = self.spaces[self.active]
            .project
            .profile
            .tracked_repositories
            .clone();
        let store = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned);
        self.repositories.reading = Some(cx.spawn(async move |this, cx| {
            let (result, (authorized, shared)) = cx
                .background_spawn(async move {
                    let authorized = match (&workspace, store) {
                        (Workspace::Project(project), Some(store)) => {
                            use globe_core::runtime::repositories::{Roots, SharedRepository};
                            (
                                Roots::read(&store, project),
                                SharedRepository::read(&store, project),
                            )
                        }
                        _ => Default::default(),
                    };
                    (discovery::scan(&workspace, &tracked), authorized)
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if s.repositories_current(revision, cx) {
                    s.repositories.reading = None;
                    s.repositories.access.authorized = authorized;
                    s.repositories.access.shared = shared;
                    match result {
                        Ok(mut list) => {
                            s.refresh_workspace(&list, cx);
                            let root = list.root.clone();
                            let folders = std::mem::take(&mut list.folders);
                            s.repositories.watching = Some(cx.spawn(async move |this, cx| {
                                if !cx.background_spawn(watch::wait(root, folders)).await {
                                    return;
                                }
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(350))
                                    .await;
                                let _ = this.update(cx, |s, cx| {
                                    if !s.repositories_current(revision, cx)
                                        || s.repositories.switching
                                    {
                                        return;
                                    }
                                    if s.repositories.actions.is_some()
                                        || s.repositories.worktrees
                                        || s.repositories.nested.is_some()
                                        || s.repositories.branch.is_some()
                                        || s.repositories.access.editing()
                                        || !s.repositories.suggestions.is_empty()
                                    {
                                        s.repositories.outdated = true;
                                        cx.notify();
                                    } else {
                                        s.open_repositories(cx);
                                    }
                                });
                            }));
                            s.repositories.listing = Some(list);
                        }
                        Err(why) => s.repositories.error = Some(why),
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn pick_repository(&mut self, import: bool, cx: &mut Context<Self>) {
        let revision = Serial(self.repositories.revision);
        let root = self.spaces[self.active].project.root.clone();
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: import,
            directories: !import,
            multiple: false,
            prompt: Some(
                if import {
                    "Select .code-workspace"
                } else {
                    "Add repository"
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let result = match picked.await {
                Ok(Ok(Some(paths))) => {
                    cx.background_spawn(async move {
                        let path = paths.first().ok_or("Choose a local path.")?;
                        if import {
                            discovery::suggestions(&root, path)
                        } else {
                            discovery::validate_folder(&root, path).map(|folder| vec![folder])
                        }
                    })
                    .await
                }
                Ok(Err(_)) => Err("Could not open the folder picker."),
                _ => return,
            };
            let _ = this.update(cx, |s, cx| {
                if !s.repositories_current(revision, cx) {
                    return;
                }
                match result {
                    Ok(mut paths) if import => {
                        let tracked = &s.spaces[s.active].project.profile.tracked_repositories;
                        paths.retain(|p| !tracked.contains(p));
                        s.repositories.error = paths
                            .is_empty()
                            .then(|| "No new local folders in this workspace file.".into());
                        s.repositories.suggestions = paths;
                        cx.notify();
                    }
                    Ok(paths) => s.track_repository(paths[0].clone(), true, cx),
                    Err(why) => {
                        s.repositories.error = Some(why.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn approve_suggestion(&mut self, path: PathBuf, revision: Serial, cx: &mut Context<Self>) {
        if !self.repositories_current(revision, cx)
            || !self.repositories.suggestions.contains(&path)
        {
            return;
        }
        let root = self.spaces[self.active].project.root.clone();
        cx.spawn(async move |this, cx| {
            let (path, check) = cx
                .background_spawn(async move {
                    let check = discovery::validate_folder(&root, &path);
                    (path, check)
                })
                .await;
            let _ = this.update(cx, |s, cx| {
                if !s.repositories_current(revision, cx)
                    || !s.repositories.suggestions.contains(&path)
                {
                    return;
                }
                match check {
                    Ok(path) => {
                        let mut remaining = std::mem::take(&mut s.repositories.suggestions);
                        remaining.retain(|folder| *folder != path);
                        s.track_repository(path, true, cx);
                        s.repositories.suggestions = remaining;
                    }
                    Err(why) => {
                        s.repositories.error = Some(why.into());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn track_repository(&mut self, path: PathBuf, add: bool, cx: &mut Context<Self>) {
        if self.repositories.switching || self.repositories.access.saving {
            return;
        }
        if self.has_repository_approval(&path) {
            self.repositories.error =
                Some("Revoke agent access before removing this folder.".into());
            cx.notify();
            return;
        }
        if self.shared_repository(&path).is_some() {
            self.repositories.error = Some("Stop sharing Git before removing this folder.".into());
            cx.notify();
            return;
        }
        if !add {
            let threads = &self.spaces[self.active].threads;
            if let Err(reason) = threads
                .iter()
                .try_for_each(|chat| chat.read(cx).can_leave_repository(&path, cx))
            {
                self.repositories.error = Some(reason.into());
                cx.notify();
                return;
            }
            for chat in threads {
                chat.update(cx, |chat, cx| chat.leave_repository(&path, cx));
            }
        }
        let tracked = &mut self.spaces[self.active]
            .project
            .profile
            .tracked_repositories;
        if add {
            if tracked.contains(&path) {
                self.repositories.error = Some("This repository is already included.".into());
                cx.notify();
                return;
            }
            if tracked.len() >= MAX_REPOSITORIES {
                self.repositories.error = Some(
                    "Remove a folder before adding another. A project can track 128 folders."
                        .into(),
                );
                cx.notify();
                return;
            }
            tracked.push(path);
        } else {
            tracked.retain(|item| item != &path);
        }
        self.save();
        self.open_repositories(cx);
    }
}
