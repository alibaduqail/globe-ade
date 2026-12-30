use super::{Destination, Entry, Palette, Shell, View};
use crate::{
    shell::{OpenedFolder, Origin, finder::Purpose, inbox::Scope},
    spaces::ThreadEnvMode,
    ui,
};
use globe_core::{
    git::external::{self, ExternalWorktree},
    readable::visible,
};
use gpui::{App, AppContext, Context, PromptLevel, Window};

impl Shell {
    pub(in crate::shell) fn can_choose_worktree(&self, cx: &App) -> bool {
        let space = &self.spaces[self.active];
        !self.placeholder
            && space.origin == Origin::Project
            && self
                .engine
                .thread(space.threads[space.selected].read(cx).id())
                .is_some_and(|thread| thread.repository())
    }

    pub(in crate::shell) fn choose_worktree(
        &mut self,
        purpose: Purpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_choose_worktree(cx) || self.overlaid() {
            return;
        }
        let space = &self.spaces[self.active];
        let owner = space.id();
        let project = space.project.root.clone();
        let profile = self
            .engine
            .archive()
            .map(|archive| archive.root().to_owned());
        let chat = self.focused_chat(window, cx);
        let view = cx.new(|cx| {
            let mut palette = Palette::new(
                Vec::new(),
                None,
                Some("Find a worktree by branch or folder"),
                window,
                cx,
            );
            palette.set_choices(Vec::new(), "Looking for Git worktrees…", cx);
            palette
        });
        let id = view.entity_id();
        self.present_commands(chat, view, Vec::new(), window, cx);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move { external::list(&project, profile.as_deref()) })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let Some(View::Search(view, actions)) =
                    shell.commands.as_mut().map(|cmd| &mut cmd.view)
                else {
                    return;
                };
                if view.entity_id() != id {
                    return;
                }
                let mut entries = Vec::new();
                let empty = match result {
                    _ if shell.spaces[shell.active].id() != owner => {
                        "The active project changed. Open its worktrees again."
                    }
                    Err(why) => why,
                    Ok(trees) => {
                        for tree in trees {
                            if Origin::of(&tree.root, cx) != Origin::Project {
                                continue;
                            }
                            entries.push(Entry {
                                title: tree.branch.as_deref().map_or_else(
                                    || format!("Detached HEAD · {}", &tree.head[..8]),
                                    |name| visible(name).into_owned(),
                                ),
                                detail: visible(&ui::path(&tree.root)).into_owned(),
                            });
                            actions.push(Destination::OpenWorktree(Box::new(tree), purpose));
                        }
                        if entries.is_empty() {
                            "No other local worktrees are available for this project."
                        } else {
                            "No matching worktrees."
                        }
                    }
                };
                view.update(cx, |palette, cx| palette.set_choices(entries, empty, cx));
            });
        })
        .detach();
    }

    pub(super) fn review_worktree(
        &mut self,
        tree: &ExternalWorktree,
        purpose: Purpose,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.forge_prompt.is_some()
            || self.project_change.is_some()
            || !self.can_choose_worktree(cx)
        {
            return;
        }
        let space = &self.spaces[self.active];
        let owner = space.id();
        let project = space.project.root.clone();
        let details = format!(
            "Project  {project:?}\nWorktree  {:?}\nBranch  {}\nCommit  {}\n\nNew projects start in Local mode. Removing the project leaves this checkout and its edits in place. No setup scripts will run.",
            tree.root,
            visible(tree.branch.as_deref().unwrap_or("Detached HEAD")),
            tree.head,
        );
        let id = uuid::Uuid::new_v4().to_string();
        self.forge_prompt = Some(id.clone());
        let answer = window.prompt(
            PromptLevel::Warning,
            "Open this worktree as a local project?",
            Some(&details),
            &["Cancel", "Open project"],
            cx,
        );
        let tree = tree.clone();
        cx.spawn_in(window, async move |this, cx| {
            let checked = if ui::prompt_choice(answer, cx).await == Some(1) {
                Some(
                    cx.background_spawn(async move {
                        tree.recheck(&project)?;
                        let workspace = OpenedFolder::workspace(&tree.root, None);
                        Ok::<_, String>(OpenedFolder {
                            root: tree.root,
                            workspace,
                            initial_workspace: Some(ThreadEnvMode::Local),
                        })
                    })
                    .await,
                )
            } else {
                None
            };
            let _ = this.update_in(cx, |shell, window, cx| {
                if shell.forge_prompt.as_ref() != Some(&id) {
                    return;
                }
                shell.forge_prompt = None;
                let Some(result) = checked else { return };
                if !window.is_window_active()
                    || shell.spaces[shell.active].id() != owner
                    || shell.overlaid()
                    || shell.finder.is_some()
                    || shell.question.is_some()
                    || shell.profile.is_some()
                    || shell.panel.is_some()
                    || shell.welcome.is_some()
                    || shell.project_change.is_some()
                {
                    return;
                }
                let Ok(folder) = result else {
                    shell.error = Some("That worktree changed or is unavailable. Choose it again.");
                    shell.sidebar_collapsed = false;
                    cx.notify();
                    return;
                };
                shell.add_projects(vec![folder], Default::default(), window, cx);
                match purpose {
                    Purpose::Filter => shell.inbox.scope = Scope::Project,
                    Purpose::Start => shell.new_in_project(window, cx),
                }
                cx.notify();
            });
        })
        .detach();
    }
}
