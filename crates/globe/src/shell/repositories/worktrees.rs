use super::{
    view::{column, hint, path_label, row},
    *,
};
use crate::{
    environment::project_config::{ProjectFile, Submodules},
    shell::Space,
    spaces::{InheritedWorkspace, ThreadEnvMode},
};
use globe_engine::thread::WorkspaceChoice;

impl Space {
    fn inherit_workspace(
        &mut self,
        file: InheritedWorkspace,
        mode: Option<ThreadEnvMode>,
        cx: &mut App,
    ) {
        let before = self.project.profile.starting_workspace();
        self.project.profile.inherited_workspace = file;
        self.project.profile.environment_workspace = mode;
        let after = self.project.profile.starting_workspace();
        let selected = &self.threads[self.selected];
        if before != after
            && self
                .project
                .groups
                .members(selected.read(cx).id())
                .is_none()
        {
            selected.update(cx, |chat, cx| chat.start_workspace(after, cx));
        }
    }
}

impl Shell {
    pub(super) fn refresh_workspace(&mut self, list: &Listing, cx: &mut Context<Self>) {
        let file = list.project.as_ref().map_or_else(
            |why| InheritedWorkspace::Unavailable(why),
            ProjectFile::workspace,
        );
        self.spaces[self.active].inherit_workspace(file, self.environment_workspace, cx);
    }

    pub(in crate::shell) fn apply_environment_workspace(
        &mut self,
        mode: Option<ThreadEnvMode>,
        cx: &mut Context<Self>,
    ) {
        self.environment_workspace = mode;
        for space in &mut self.spaces {
            if space.origin != Origin::Project {
                continue;
            }
            space.inherit_workspace(space.project.profile.inherited_workspace, mode, cx);
        }
        cx.notify();
    }

    pub(super) fn worktree_settings(&self, revision: Serial, cx: &Context<Self>) -> Div {
        let profile = &self.spaces[self.active].project.profile;
        let source = match (profile.workspace, profile.workspace_source()) {
            (Some(_), _) => "Project settings",
            (_, InheritedWorkspace::Environment(_)) => "Environment",
            (_, InheritedWorkspace::File(_)) => "t3.json",
            _ => "Globe",
        };
        let choice = match profile.starting_workspace() {
            WorkspaceChoice::Project => "Local",
            WorkspaceChoice::NewWorktree => "New worktree",
        };
        let mut options = row();
        for (id, label, mode) in [
            ("repo-environment-inherit", "Inherit", None),
            (
                "repo-environment-local",
                "Local",
                Some(ThreadEnvMode::Local),
            ),
            (
                "repo-environment-worktree",
                "New worktree",
                Some(ThreadEnvMode::Worktree),
            ),
        ] {
            options = options.child(
                button(id, label)
                    .small()
                    .selected(self.environment_workspace == mode)
                    .acts_on(revision)
                    .on_click(cx.listener(move |s, rev, _, cx| {
                        if s.repositories_current(*rev, cx)
                            && s.repositories.worktrees
                            && !s.saving_workspace_preference()
                        {
                            s.apply_environment_workspace(mode, cx);
                            s.save();
                        }
                    })),
            );
        }
        let mut view = column()
            .child(row().child(button("repo-worktrees-back", "‹ Repositories")
                .small().quiet().acts_on(revision)
                .on_click(cx.listener(|s, rev, _, cx| {
                    if s.repositories_current(*rev, cx) {
                        s.repositories.worktrees = false;
                        cx.notify();
                    }
                }))))
            .child(div().font_weight(FontWeight::SEMIBOLD).child("Worktree settings"))
            .child("New Git threads in this environment")
            .child(options)
            .child(hint("Project settings take priority. Inherit uses each project’s t3.json, then Globe’s built-in choice. Existing conversations keep their workspace."))
            .child(hint(format!("This project · {choice} · {source}")));
        let Some(list) = &self.repositories.listing else {
            return view.child(hint("Reading t3.json…"));
        };
        let file = match &list.project {
            Err(why) => return view.child(hint(*why).text_color(ui::DANGER)),
            Ok(file) => file,
        };
        if self.repositories.outdated {
            view = view.child(hint(
                "The project changed. Refresh Repositories to see its current settings.",
            ));
        }
        if let Some(path) = &file.icon_path {
            view = view.child(hint(format!("Project icon · {}", path_label(path))));
        }
        if let Some(mode) = file.worktree_submodules {
            let mode = match mode {
                Submodules::Recursive => "recursive",
                Submodules::TopLevel => "top-level",
                Submodules::None => "none",
            };
            view = view.child(hint(format!("Submodules in t3.json · {mode}")));
        }
        if let Some(path) = &file.worktree_sparse_patterns_path {
            view = view.child(hint(format!(
                "Sparse patterns in t3.json · {}",
                path_label(path)
            )));
        }
        if let Some(layout) = &file.worktree_layout {
            view = view.child(hint(
                "Globe keeps its own checkout layout. These project commands are inactive.",
            ));
            for (label, command) in [
                ("Create", Some(&layout.create)),
                ("Remove", layout.remove.as_ref()),
            ] {
                if let Some(command) = command {
                    view = view.child(hint(label)).child(
                        div()
                            .font_family(ui::code(cx))
                            .whitespace_normal()
                            .child(visible(command).into_owned()),
                    );
                }
            }
        }
        view
    }
}
