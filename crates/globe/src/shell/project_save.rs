//! A reviewed change reaches the sidebar only after the owner has saved it.
//! While the disk is busy each newer settings snapshot carries the same request.
use super::{
    Origin, Project, Settings, Shell, board::NeedsPage, project_delete::ReviewedDeletion,
    project_tools::matches_project,
};
use globe_engine::engine::{
    Engine, Space, SpacesSave,
    cli::{environment::Workspace, project_create::Registration, project_update::Edit},
    space_id,
};
use gpui::{Context, Window};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Read},
    path::Path,
    sync::{Arc, OnceLock},
};

type Review = dyn Fn(&Settings) -> Result<(), String> + Send + Sync;

pub(super) enum Change {
    Add(Box<Project>, Box<Review>, Option<Box<Registration>>),
    Update(Box<Edit>),
    Delete(Box<ReviewedDeletion>),
    Workspace(Workspace),
}

pub(super) struct Pending {
    change: Change,
    approval: SpacesSave,
    saved: OnceLock<bool>,
    uncertain: OnceLock<([u8; 32], Vec<Space>)>,
    answer: async_channel::Sender<Result<(), String>>,
}

impl Pending {
    // Relinking offers every remaining copy to the host, possibly before
    // the window has handled the save receipt and dropped the project's chats.
    fn close_deleted_copies(&self, engine: &Engine) {
        if let Change::Delete(review) = &self.change {
            for id in &review.copies {
                if let Some(copy) = engine.thread(id)
                    && copy.read(|thread| thread.record().project == review.request.root)
                {
                    copy.close();
                }
            }
        }
    }

    pub(super) fn recover(&self, file: &Path, engine: &Engine) -> io::Result<()> {
        use rustix::fs::{Mode, OFlags, open};
        if let Some(saved) = self.saved.get() {
            if *saved {
                self.close_deleted_copies(engine);
            }
            return Ok(());
        }
        let Some((expected, spaces)) = self.uncertain.get() else {
            return Ok(());
        };
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let matches = match open(file, flags, Mode::empty()) {
            Ok(fd) => {
                let input = std::fs::File::from(fd);
                let meta = input.metadata()?;
                if !meta.is_file() || meta.len() > 16 << 20 {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                let mut bytes = Vec::new();
                input.take(meta.len() + 1).read_to_end(&mut bytes)?;
                if bytes.len() as u64 != meta.len() {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                <[u8; 32]>::from(Sha256::digest(&bytes)) == *expected
            }
            Err(rustix::io::Errno::NOENT) => false,
            Err(error) => return Err(error.into()),
        };
        if matches {
            self.close_deleted_copies(engine);
            engine.set_spaces(spaces.clone());
            self.finish(Ok(()));
        } else {
            self.finish(Err(
                "The host didn’t save the reviewed project change.".into()
            ));
        }
        Ok(())
    }

    fn finish(&self, outcome: Result<(), String>) {
        if self.saved.set(outcome.is_ok()).is_ok() {
            let _ = self.answer.try_send(outcome);
        }
    }

    // Calls are serialized. A second snapshot may reach the disk before
    // the window has heard the first outcome.
    fn include(&self, snapshot: &mut Settings, visible: &mut usize) -> Result<(), String> {
        let first = match self.saved.get() {
            Some(false) => return Ok(()),
            Some(true) => false,
            None if !self.approval.available() => {
                return Err("The host changed during review.".into());
            }
            None => true,
        };
        match &self.change {
            Change::Add(project, guard, _) => {
                if first {
                    guard(snapshot)?;
                }
                if snapshot
                    .projects
                    .iter()
                    .chain(&snapshot.removed)
                    .any(|p| p.root == project.root)
                {
                    return Err("The project list changed during registration.".into());
                }
                snapshot.projects.insert(*visible, (**project).clone());
                *visible += 1;
                Ok(())
            }
            Change::Update(request) => {
                let project = snapshot.projects[..*visible]
                    .iter_mut()
                    .enumerate()
                    .find(|(i, p)| (!first || *i == snapshot.active) && matches_project(request, p))
                    .ok_or("The project changed during review.")?
                    .1;
                if let Some(title) = &request.title {
                    project.profile.name.clone_from(title);
                }
                if let Some(change) = &request.model {
                    project.profile.model.clone_from(&change.after);
                }
                Ok(())
            }
            Change::Delete(review) => review.include(snapshot, visible, first),
            Change::Workspace(review) => {
                if first
                    && (snapshot.workspace != review.before.map(Into::into)
                        || snapshot
                            .projects
                            .get(snapshot.active)
                            .is_none_or(|project| space_id(&project.root) != review.owner.project))
                {
                    return Err(
                        "The active project or workspace preference changed during review.".into(),
                    );
                }
                snapshot.workspace = review.after.map(Into::into);
                Ok(())
            }
        }
    }
}

pub(super) fn shared(project: &Project) -> Space {
    Space {
        root: project.root.clone(),
        name: project.name(),
        symbol: project.profile.symbol.clone(),
        colors: (
            project.theme.top.colors().0,
            project.theme.bottom.colors().0,
        ),
        model: project.profile.model.clone(),
        instructions: project.instructions,
    }
}

pub(super) fn write(
    ticket: SpacesSave,
    mut snapshot: Settings,
    mut visible: usize,
    pending: Option<Arc<Pending>>,
) -> io::Result<()> {
    // Coalesced settings writes must wait for the previous host's decision.
    if pending
        .as_ref()
        .is_some_and(|edit| edit.uncertain.get().is_some() && edit.saved.get().is_none())
    {
        return Err(io::ErrorKind::NotConnected.into());
    }
    if let Some(edit) = &pending
        && let Err(error) = edit.include(&mut snapshot, &mut visible)
    {
        edit.finish(Err(error));
    }
    let result = serde_json::to_vec_pretty(&snapshot)
        .map_err(io::Error::from)
        .and_then(|bytes| {
            let spaces = || snapshot.projects[..visible].iter().map(shared).collect();
            let receipt = pending
                .as_ref()
                .filter(|edit| edit.saved.get().is_none())
                .map(|edit| (edit, Sha256::digest(&bytes).into()));
            let result = match receipt.as_ref().map(|(edit, _)| &edit.change) {
                Some(Change::Delete(review)) => {
                    ticket.commit_deletion(bytes, spaces(), &review.request)
                }
                Some(Change::Workspace(review)) => ticket.commit_workspace(bytes, spaces(), review),
                Some(Change::Update(review)) if review.model.is_some() => {
                    ticket.commit_project_update(bytes, spaces(), review)
                }
                Some(Change::Add(_, _, registration)) => {
                    ticket.commit(bytes, spaces(), registration.as_deref())
                }
                _ => ticket.commit(bytes, spaces(), None),
            };
            if let Some((edit, digest)) = receipt
                && result
                    .as_ref()
                    .is_err_and(|e| e.kind() == io::ErrorKind::ConnectionAborted)
            {
                let _ = edit.uncertain.set((digest, spaces()));
            }
            result
        });
    if let Some(edit) = pending
        && edit.uncertain.get().is_none()
    {
        edit.finish(result.as_ref().map(|_| ()).map_err(|_| {
            if matches!(edit.change, Change::Workspace(_)) {
                "The host could not confirm this change. Read the environment before retrying.".into()
            } else {
                "The host could not confirm the project save. Check the project list before retrying.".into()
            }
        }));
    }
    result
}

impl Shell {
    pub(super) fn saving_workspace_preference(&self) -> bool {
        self.project_change
            .as_ref()
            .is_some_and(|edit| matches!(edit.change, Change::Workspace(_)))
    }

    pub(super) fn deleting_project(&self) -> bool {
        self.project_change
            .as_ref()
            .is_some_and(|edit| matches!(edit.change, Change::Delete(_)))
    }

    #[cfg(test)]
    pub(super) fn register_project(
        &mut self,
        project: Project,
        window: &mut Window,
        cx: &mut Context<Self>,
        guard: impl Fn(&Settings) -> Result<(), String> + Send + Sync + 'static,
        done: impl FnOnce(Result<(), String>) + 'static,
    ) {
        self.register_reviewed_project(project, None, window, cx, guard, done);
    }

    pub(super) fn register_reviewed_project(
        &mut self,
        mut project: Project,
        registration: Option<Registration>,
        window: &mut Window,
        cx: &mut Context<Self>,
        guard: impl Fn(&Settings) -> Result<(), String> + Send + Sync + 'static,
        done: impl FnOnce(Result<(), String>) + 'static,
    ) {
        if Origin::of(&project.root, cx) != Origin::Project {
            return done(Err("Choose a project outside the scratch folder.".into()));
        }
        project.profile.environment_workspace = self.environment_workspace;
        self.save_project_change(
            Change::Add(
                Box::new(project),
                Box::new(guard),
                registration.map(Box::new),
            ),
            window,
            cx,
            done,
        );
    }

    pub(super) fn save_project_change(
        &mut self,
        change: Change,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(Result<(), String>) + 'static,
    ) {
        let approval = self.engine.prepare_spaces_save();
        if self.project_change.is_some()
            || self.welcome.is_some()
            || self.unread.holds_the_only_copy()
            || self.engine.archive().is_none_or(|archive| {
                self.preferences.as_deref() != Some(archive.root().join("spaces.json").as_path())
            })
            || !approval.available()
        {
            return done(Err("Globe cannot save a project change right now.".into()));
        }
        let (answer, received) = async_channel::bounded(1);
        self.project_change = Some(Arc::new(Pending {
            change,
            approval,
            answer,
            saved: OnceLock::new(),
            uncertain: OnceLock::new(),
        }));
        if self.deleting_project() {
            cx.notify();
        }
        self.save();
        cx.spawn_in(window, async move |this, cx| {
            let result = received
                .recv()
                .await
                .unwrap_or_else(|_| Err("Project save cancelled.".into()));
            let _ = this.update_in(cx, |shell, window, cx| {
                let Some(pending) = shell.project_change.take() else {
                    return done(Err("The project review expired.".into()));
                };
                cx.notify();
                if let Err(error) = result {
                    return done(Err(error));
                }
                match &pending.change {
                    Change::Workspace(review) => {
                        shell.apply_environment_workspace(review.after.map(Into::into), cx);
                    }
                    Change::Add(project, ..) => {
                        if !shell.spaces.iter().any(|s| s.project.root == project.root) {
                            let index = shell.spaces.len();
                            shell.insert((**project).clone(), window, cx);
                            shell.load_threads(index, window, cx);
                        }
                    }
                    Change::Update(request) => {
                        let Some(index) = shell
                            .spaces
                            .iter()
                            .position(|s| matches_project(request, &s.project))
                        else {
                            return done(Err("The project changed after the save.".into()));
                        };
                        if index == shell.active
                            && let Some(editor) = &mut shell.profile
                        {
                            if let Some(title) = &request.title {
                                editor.rename_if_unchanged(
                                    &shell.spaces[index].project.profile.name,
                                    title,
                                    window,
                                    cx,
                                );
                            }
                            if let Some(change) = &request.model {
                                editor.update_model_if_unchanged(&change.before, &change.after);
                            }
                        }
                        if let Some(title) = &request.title {
                            let space = &mut shell.spaces[index];
                            space.project.profile.name.clone_from(title);
                            for chat in &space.threads {
                                chat.update(cx, |chat, cx| chat.label_project(&space.project, cx));
                            }
                        }
                        if let Some(change) = &request.model {
                            shell.apply_default(index, change.after.clone(), cx);
                        }
                    }
                    Change::Delete(review) => {
                        let root = &review.request.root;
                        shell.removed.retain(|p| p.root != *root);
                        shell.undo = None;
                        shell.thread_menu = None;
                        shell.leave_overlays(cx);
                        shell.needs = NeedsPage::new(shell.needs.pane.clone());
                        if let Some(index) =
                            shell.spaces.iter().position(|s| s.project.root == *root)
                        {
                            shell.host.pending_boards.remove(&shell.spaces[index].id());
                            shell.detach_space(index, cx);
                            shell.activate(window, cx);
                        }
                    }
                }
                done(Ok(()));
            });
        })
        .detach();
    }
}
