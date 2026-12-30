use super::{RunScript, script_id};
use crate::{
    environment::project_config::Script,
    shell::{Origin, Page, Shell},
};
use globe_core::git::Workspace;
use gpui::{App, Context, EntityId, WeakEntity, Window};
use std::{collections::HashSet, path::Path};

pub(super) fn id(root: &Path, script: &Script) -> String {
    script
        .id
        .as_deref()
        .filter(|id| script_id::valid(id))
        .map_or_else(|| script_id::legacy(root, &script.name), str::to_owned)
}

pub(crate) struct ScriptGuard {
    owner: WeakEntity<Shell>,
    chat: EntityId,
    id: String,
}

impl ScriptGuard {
    pub(crate) fn current(&self, script: &Script, workspace: &Workspace, cx: &App) -> bool {
        let Some(shell) = self.owner.upgrade() else {
            return false;
        };
        let shell = shell.read(cx);
        shell.shortcut_workspace(self.chat, cx).as_ref() == Some(workspace)
            && shell.local_script(&self.id, cx) == Some(script)
    }
}

impl Shell {
    fn saved_scripts<'a>(
        &'a self,
        cx: &'a App,
    ) -> impl Iterator<Item = (Option<EntityId>, String, &'a Script)> {
        self.spaces
            .iter()
            .map(|s| {
                (
                    Some(s.id()),
                    &s.project.root,
                    &s.environment.read(cx).actions,
                )
            })
            .chain(
                self.removed
                    .iter()
                    .map(|p| (None, &p.root, &p.profile.environment.actions)),
            )
            .flat_map(|(source, root, items)| {
                items
                    .iter()
                    .map(move |script| (source, id(root, script), script))
            })
    }

    pub(in crate::shell) fn script_command(&self, script: &Script) -> RunScript {
        RunScript(id(&self.spaces[self.active].project.root, script))
    }

    pub(in crate::shell) fn action_id(
        &self,
        previous: Option<&Script>,
        name: &str,
        cx: &App,
    ) -> Option<String> {
        if let Some(script) = previous {
            return Some(id(&self.spaces[self.active].project.root, script));
        }
        let mut taken: HashSet<_> = self.saved_scripts(cx).map(|(_, id, _)| id).collect();
        // A deleted project or action can leave its key in the user's profile.
        taken.extend(self.shortcuts.reserved_script_ids().map(str::to_owned));
        script_id::next(name, &taken)
    }

    pub(super) fn script_rows(&self, cx: &App) -> std::collections::BTreeMap<String, String> {
        let mut rows = std::collections::BTreeMap::new();
        let active = &self.spaces[self.active];
        if active.origin == Origin::Project && !self.placeholder && self.server_view().is_none() {
            let mut taken = HashSet::new();
            let mut duplicates = HashSet::new();
            for (project, id, script) in self.saved_scripts(cx) {
                if project == Some(active.id()) {
                    let name = globe_core::readable::visible(&script.name);
                    rows.insert(format!("script.{id}.run"), format!("Review {name}"));
                }
                if !taken.insert(id.clone()) {
                    duplicates.insert(id);
                }
            }
            for id in duplicates {
                if let Some(title) = rows.get_mut(&format!("script.{id}.run")) {
                    *title = "Duplicate action ID · shortcut disabled".into();
                }
            }
        }
        for id in self.shortcuts.script_bindings() {
            rows.entry(format!("script.{id}.run"))
                .or_insert_with(|| "Unavailable in this project".to_owned());
        }
        rows
    }

    pub(super) fn local_script<'a>(&'a self, wanted: &str, cx: &'a App) -> Option<&'a Script> {
        let active = &self.spaces[self.active];
        if active.origin != Origin::Project || self.placeholder || self.server_view().is_some() {
            return None;
        }
        let mut matches = self.saved_scripts(cx).filter(|(_, id, _)| id == wanted);
        let (project, _, script) = matches.next()?;
        (project == Some(active.id()) && matches.next().is_none()).then_some(script)
    }

    fn shortcut_workspace(&self, chat: EntityId, cx: &App) -> Option<Workspace> {
        let active = &self.spaces[self.active];
        if self.panel.is_some()
            || self.stash.is_some()
            || self.question.is_some()
            || self.overlaid()
            || self.finder.is_some()
            || self.thread_menu.is_some()
            || active.page != Page::Chat
        {
            return None;
        }
        let selected = &active.threads[active.selected];
        if selected.entity_id() != chat || self.popped(selected) {
            return None;
        }
        let thread = self.engine.thread(selected.read(cx).id())?;
        thread.read_open(|t| t.workspace())?
    }

    pub(in crate::shell) fn review_script_shortcut(
        &mut self,
        key: &RunScript,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(script) = self.local_script(&key.0, cx).cloned() else {
            cx.propagate();
            return;
        };
        let chat = self.focused_chat(window, cx);
        let Some(workspace) = self.shortcut_workspace(chat.entity_id(), cx) else {
            cx.propagate();
            return;
        };
        let guard = ScriptGuard {
            owner: cx.weak_entity(),
            chat: chat.entity_id(),
            id: key.0.clone(),
        };
        if let Err(reason) = chat.update(cx, |chat, cx| {
            chat.repository_actions(workspace, Some((script, guard)), window, cx)
        }) {
            self.error = Some(reason);
            cx.notify();
        }
    }
}
