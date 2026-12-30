//! Only the native profile owns tools. Each launch resolves references in
//! the host, never in the UI or in a project settings file.
mod discovery;
mod editor;
mod oauth;
mod review;
#[cfg(test)]
mod tests;
mod view;

use super::Shell;
use crate::{
    models::Catalog,
    press::{Fixed, Serial},
    ui::{self, button},
};
use editor::{Edit, Editor};
use globe_core::runtime::servers::{Config, Effective, Server, Transport};
use globe_engine::engine::space_id;
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

/// The composer needs just the names. Keep executable paths and environment
/// references out of global app state, chat history and the sync protocol.
#[derive(Default)]
pub(crate) struct HiddenSkills {
    shared: BTreeSet<String>,
    projects: BTreeMap<String, BTreeMap<String, bool>>,
}

impl Global for HiddenSkills {}

impl HiddenSkills {
    fn from_config(config: &Config) -> Self {
        let projects = config
            .project_settings_overrides
            .iter()
            .filter(|(_, p)| !p.disabled_skills.is_empty())
            .map(|(id, p)| {
                (
                    id.clone(),
                    p.disabled_skills
                        .iter()
                        .map(|(name, &hidden)| (name.to_ascii_lowercase(), hidden))
                        .collect(),
                )
            })
            .collect();
        Self {
            shared: config
                .disabled_skills
                .iter()
                .map(|s| s.to_ascii_lowercase())
                .collect(),
            projects,
        }
    }

    pub(crate) fn hidden(&self, project: &str, name: &str) -> bool {
        let name = name.to_ascii_lowercase();
        self.projects
            .get(project)
            .and_then(|map| map.get(&name))
            .copied()
            .unwrap_or_else(|| self.shared.contains(&name))
    }
}

#[derive(Default)]
pub(super) struct Tools {
    config: Config,
    scope: Option<String>,
    loaded: bool,
    pending: Option<Task<()>>,
    revision: usize,
    issues: BTreeMap<String, String>,
    error: Option<String>,
    editor: Option<Editor>,
    discovered: Option<discovery::Search>,
    sign_in: Option<oauth::SignIn>,
    remove: Option<String>,
    skill: Option<Entity<InputState>>,
}

impl Shell {
    pub(super) fn load_hidden_skills(&self, cx: &mut Context<Self>) {
        let Some(root) = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
        else {
            return;
        };
        let read = cx.background_spawn(async move {
            Config::read(&root)
                .map(|c| HiddenSkills::from_config(&c))
                .unwrap_or_default()
        });
        cx.spawn(async move |this, cx| {
            let names = read.await;
            let _ = this.update(cx, |shell, cx| {
                if shell.tools.revision == 0 {
                    cx.set_global(names);
                }
            });
        })
        .detach();
    }

    pub(super) fn open_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.skill.is_none() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Skill name"));
            cx.subscribe_in(
                &input,
                window,
                |s, _, event: &InputEvent, w, cx| match event {
                    InputEvent::PressEnter { .. } => s.hide_named_skill(w, cx),
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            )
            .detach();
            self.tools.skill = Some(input);
        }
        if self
            .tools
            .scope
            .as_ref()
            .is_some_and(|id| !self.spaces.iter().any(|s| space_id(&s.project.root) == *id))
        {
            self.tools.scope = None;
            self.tools.editor = None;
            self.tools.cancel_sign_in();
        }
        if self.tools.editor.is_none() && self.tools.sign_in.is_none() {
            self.load_tools(None, window, cx);
        }
    }

    fn load_tools(&mut self, change: Option<Config>, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.pending.is_some() {
            return;
        }
        let Some(root) = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
        else {
            self.tools.error = Some("A local Globe profile is needed to configure tools.".into());
            cx.notify();
            return;
        };
        let expected = self.tools.config.clone();
        let scope = self.tools.scope.clone();
        let projects = self
            .spaces
            .iter()
            .map(|s| s.project.root.clone())
            .collect::<Vec<_>>();
        let writing = change.is_some();
        self.tools.error = None;
        self.tools.remove = None;
        self.tools.discovered = None;
        self.tools.revision += 1;
        let job = cx.background_spawn(async move {
            let mut config = Config::read(&root)?;
            if let Some(change) = change {
                if config != expected {
                    return Err("Tools changed outside this window. Cancel any draft and reload before saving.".to_owned());
                }
                globe_engine::mcp_gateway::save(&root, &expected, &change)?;
                config = change;
            }
            let roots = projects.iter().map(|p| p.as_path()).collect::<Vec<_>>();
            let issues = config.effective(scope.as_deref()).servers.into_iter()
                .filter(|(_, server)| server.enabled)
                .filter_map(|(name,server)| {
                    server.transport.check(&roots).err().map(|issue| (name, issue))
                }).collect();
            Ok((config,issues))
        });
        self.tools.pending = Some(cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let _ = this.update_in(cx, |shell, w, cx| {
                let state = &mut shell.tools;
                state.pending = None;
                match result {
                    Ok((config, issues)) => {
                        cx.set_global(HiddenSkills::from_config(&config));
                        state.loaded = true;
                        state.config = config;
                        state.issues = issues;
                        state.editor = None;
                        if writing && let Some(skill) = &state.skill {
                            skill.update(cx, |input, cx| input.set_value("", w, cx));
                        }
                    }
                    Err(error) => {
                        if !writing {
                            state.loaded = false;
                            cx.set_global(HiddenSkills::default());
                        }
                        state.error = Some(error);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn tools_scope(&mut self, scope: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.tools.editor.is_some()
            || self.tools.pending.is_some()
            || self.tools.sign_in.is_some()
        {
            return;
        }
        self.tools.scope = scope;
        self.load_tools(None, window, cx);
    }

    fn save_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.tools.editor else {
            return;
        };
        let scope = self.tools.scope.as_deref();
        let mut config = self.tools.config.clone();
        let candidate = editor.collect(cx).and_then(|(name, server)| {
            if editor.adding() && config.effective(scope).servers.contains_key(&name) {
                return Err("This server name is in use. Edit its existing entry.".into());
            }
            config.put(scope, name, server);
            config.validate()?;
            Ok(config)
        });
        match candidate {
            Ok(config) => self.load_tools(Some(config), window, cx),
            Err(message) => {
                self.tools.error = Some(message);
                cx.notify();
            }
        }
    }

    fn hide_named_skill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = &self.tools.skill else {
            return;
        };
        let name = input.read(cx).value().trim().to_owned();
        self.hide_skill(&name, true, window, cx);
    }

    fn hide_skill(&mut self, name: &str, hide: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut config = self.tools.config.clone();
        match config.hide_skill(self.tools.scope.as_deref(), name, hide) {
            Ok(()) => self.load_tools(Some(config), window, cx),
            Err(message) => {
                self.tools.error = Some(message);
                cx.notify();
            }
        }
    }
}

fn column() -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(9.))
        .w_full()
        .min_w_0()
        .text_size(px(13.))
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(8.))
}

fn hint(value: impl Into<SharedString>) -> Div {
    div()
        .text_color(ui::MUTED)
        .line_height(px(18.))
        .child(value.into())
}
