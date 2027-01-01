//! Local agents are added by the user, never discovered in a checkout.
//! Saving a profile does not execute it. Arguments pass directly to the program.
mod browse;
mod presets;
mod registry;

use super::Shell;
use crate::{
    accounts::maintenance::{Event as MaintenanceEvent, Manager},
    models::Catalog,
    press::Serial,
    ui::{self, button},
};
use globe_core::{
    login_shell,
    runtime::acp::{self, AcpModels, Auth, Check},
};
use globe_engine::models::LocalAgent;
use gpui::{prelude::*, *};
use gpui_component::input::{
    Escape, IndentInline, Input, InputEvent, InputState, OutdentInline, Textarea, TextareaState,
};
use presets::{PRESETS, Preset, Setup};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Editing,
    ReadingRegistry,
    Checking(usize),
    Probing(usize),
    Paused,
}

/// A change to the order of the saved model IDs. The first one starts threads
/// that name no model.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Step {
    First,
    Up,
    Down,
    Remove,
}

fn arrange(models: &mut Vec<String>, id: &str, step: Step) -> bool {
    let Some(at) = models.iter().position(|m| m == id) else {
        return false;
    };
    let to = match step {
        Step::Remove => {
            models.remove(at);
            return true;
        }
        Step::First => 0,
        Step::Up => at.saturating_sub(1),
        Step::Down => at + 1,
    };
    if to == at || to >= models.len() {
        return false;
    }
    let model = models.remove(at);
    models.insert(to, model);
    true
}

/// A name no saved agent uses, so the copy gets its own identity and threads.
fn copy_name(name: &str, agents: &[LocalAgent]) -> String {
    let base = match name.rsplit_once(' ') {
        Some((base, n)) if !base.is_empty() && n.parse::<u32>().is_ok() => base,
        _ => name,
    };
    let end = base
        .char_indices()
        .map(|(i, c)| i + c.len_utf8())
        .take_while(|&end| end <= 100)
        .last()
        .unwrap_or(0);
    let base = &base[..end];
    (2u32..)
        .map(|n| format!("{base} {n}"))
        .find(|candidate| {
            !agents
                .iter()
                .any(|a| a.name().eq_ignore_ascii_case(candidate))
        })
        .unwrap_or_default()
}

pub(super) struct Form {
    maintenance: Option<Entity<Manager>>,
    registry: Option<browse::Browser>,
    saved: Option<LocalAgent>,
    name: Entity<InputState>,
    command: Entity<InputState>,
    args: Entity<TextareaState>,
    models: Entity<TextareaState>,
    revision: usize,
    state: State,
    error: Option<String>,
    status: Option<String>,
    report: Option<acp::Report>,
    discovered_plan: Option<(String, bool)>,
    /// The Globe profile, where private agents keep their folders.
    profile: Option<PathBuf>,
    private: bool,
    hidden: Vec<String>,
    pending: Option<Task<()>>,
    scroll: ScrollHandle,
}

impl Form {
    pub(super) fn editing_models(&self) -> bool {
        self.saved.is_some()
    }

    /// A saved agent that is off never runs, not even for a check.
    fn saved_off(&self) -> bool {
        self.saved.as_ref().is_some_and(|agent| !agent.enabled())
    }

    /// Pi and OpenCode 2 don't speak ACP, so only ACP commands get private folders.
    fn speaks_acp(&self, cx: &App) -> bool {
        let command = self.command.read(cx).value();
        let args: Vec<String> = self
            .args
            .read(cx)
            .value()
            .lines()
            .map(str::to_owned)
            .collect();
        args != globe_core::runtime::PI_RPC_ARGS
            && !globe_core::runtime::opencode::selected(Path::new(command.trim()), &args)
    }

    fn toggle_hidden(&mut self, id: &str, cx: &App) {
        if self.state != State::Editing || self.registry.is_some() {
            return;
        }
        let models = self.model_ids(cx);
        if models.first().is_none_or(|first| first == id) || !models.iter().any(|m| m == id) {
            return;
        }
        let hidden = if let Some(at) = self.hidden.iter().position(|m| m == id) {
            self.hidden.remove(at);
            false
        } else {
            self.hidden.push(id.to_owned());
            true
        };
        self.stop(State::Editing);
        self.status = Some(if hidden {
            format!("{id} is hidden from the picker. Threads that use it keep it. Save to apply.")
        } else {
            format!("{id} is shown in the picker. Save to apply.")
        });
    }

    fn preset(&self, cx: &App) -> Option<&'static Preset> {
        let command = self.command.read(cx).value();
        let args = self.args.read(cx).value();
        let file = Path::new(&*command).file_name()?.to_str()?;
        PRESETS.iter().find(|p| {
            (file == p.command || (matches!(p.action, Setup::Cursor) && file == "agent"))
                && args.lines().eq(p.arguments.iter().copied())
        })
    }

    fn blank(&self, cx: &App) -> bool {
        self.saved.is_none()
            && self.name.read(cx).value().is_empty()
            && self.command.read(cx).value().is_empty()
            && self.args.read(cx).value().is_empty()
            && self.models.read(cx).value().is_empty()
    }

    fn accepts_preset(&self, cx: &App) -> bool {
        if self.editing_models() || !self.models.read(cx).value().is_empty() {
            return false;
        }
        let name = self.name.read(cx).value();
        let command = self.command.read(cx).value();
        self.blank(cx)
            || self.preset(cx).is_some_and(|p| {
                name == p.name
                    && (command == p.command
                        || (matches!(p.action, Setup::Cursor) && command == "agent"))
            })
    }

    fn stop(&mut self, state: State) {
        self.registry = None;
        self.reset_action(state);
    }

    fn reset_action(&mut self, state: State) {
        self.maintenance = None;
        self.pending = None;
        self.state = state;
        self.revision += 1;
        self.error = None;
        self.status = None;
        self.report = None;
    }

    fn add_models(&mut self, found: AcpModels, window: &mut Window, cx: &mut Context<Shell>) {
        let mut models = self.model_ids(cx);
        let original = models.len();
        let mut partial = found.partial;
        let total = found.ids.len();
        for model in found.ids {
            if !models.contains(&model) {
                if models.len() == AcpModels::LIMIT {
                    partial = true;
                    break;
                }
                models.push(model);
            }
        }
        let added = models.len() - original;
        if added > 0 {
            self.models
                .update(cx, |v, cx| v.set_value(models.join("\n"), window, cx));
            self.revision += 1;
        }
        self.status = Some(if partial {
            format!("Added {added}. Some IDs were invalid or exceeded the 100-model limit.")
        } else if total == 0 {
            "No models reported. Leave the list blank to use the agent’s current model.".into()
        } else if added == 0 {
            "All reported models are already listed.".into()
        } else {
            format!("Added {added}. Review the model IDs before saving.")
        });
        self.models.focus_handle(cx).focus(window, cx);
        self.scroll.scroll_to_bottom();
    }

    fn arrange_model(
        &mut self,
        id: &str,
        step: Step,
        window: &mut Window,
        cx: &mut Context<Shell>,
    ) {
        if self.state != State::Editing || self.registry.is_some() {
            return;
        }
        let mut models = self.model_ids(cx);
        if !arrange(&mut models, id, step) {
            return;
        }
        self.models
            .update(cx, |v, cx| v.set_value(models.join("\n"), window, cx));
        // Programmatic replacements do not emit InputEvent::Change.
        self.stop(State::Editing);
        self.status = Some(match models.first() {
            None => "The agent’s current model starts every thread. Save to apply.".into(),
            Some(first) if step == Step::Remove => {
                format!(
                    "Removed {id}. Threads that name no model start with {first}. Save to apply."
                )
            }
            Some(first) => format!("Threads that name no model start with {first}. Save to apply."),
        });
    }

    fn model_ids(&self, cx: &App) -> Vec<String> {
        self.models
            .read(cx)
            .value()
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    }
}

fn resolve(command: &str, projects: &[PathBuf]) -> Result<PathBuf, String> {
    let program = PathBuf::from(command.trim());
    let executable = if program.is_absolute() {
        Some(program)
    } else if program.components().count() == 1 && program.file_name().is_some() {
        login_shell::wait();
        login_shell::find(command.trim()).or_else(|| {
            login_shell::learn();
            login_shell::wait();
            login_shell::find(command.trim())
        })
    } else {
        None
    };
    let path = executable.ok_or("Use an absolute path or an executable on your login PATH.")?;
    let real = path
        .canonicalize()
        .map_err(|_| "Could not locate that program.")?;
    if projects
        .iter()
        .any(|folder| real.starts_with(folder) || path.starts_with(folder))
    {
        return Err("Choose an installed command outside your projects.".into());
    }
    if !real
        .metadata()
        .is_ok_and(|info| info.is_file() && info.permissions().mode() & 0o111 != 0)
    {
        return Err("That file is not an executable.".into());
    }
    if login_shell::managed::Cli::Antigravity.owns(&path) {
        return Ok(path);
    }
    Ok(real)
}

impl Shell {
    pub(super) fn editing_agent(&self) -> Option<&Form> {
        self.agent_form
            .as_ref()
            .filter(|f| f.state != State::Paused)
    }

    pub(super) fn pause_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.cancel_registry_read() {
            cx.notify();
            return;
        }
        if self
            .editing_agent()
            .is_some_and(|form| form.registry.is_some())
        {
            self.close_registry(false, window, cx);
            return;
        }
        if let Some(form) = &mut self.agent_form {
            form.stop(State::Paused);
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    pub(super) fn add_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = &mut self.agent_form {
            if form.state == State::Paused {
                form.state = State::Editing;
            }
            if form.editing_models() {
                form.scroll.scroll_to_bottom();
                form.models.focus_handle(cx).focus(window, cx);
            } else {
                form.scroll.set_offset(Point::default());
                form.name.focus_handle(cx).focus(window, cx);
            }
            cx.notify();
            return;
        }
        self.open_agent(None, window, cx);
    }

    fn open_agent(
        &mut self,
        saved: Option<LocalAgent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Display name"));
        let command = cx
            .new(|cx| InputState::new(window, cx).placeholder("Executable name or absolute path"));
        let args = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 5)
                .placeholder("Arguments, one per line")
        });
        let models = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 4)
                .placeholder("Model IDs offered by the agent, one per line")
        });
        for (i, field) in [&name, &command].into_iter().enumerate() {
            cx.subscribe_in(field, window, move |s, _, event: &InputEvent, w, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    w.focus_next(cx);
                }
                s.agent_edited(i, event, cx)
            })
            .detach();
        }
        for (i, field) in [&args, &models].into_iter().enumerate() {
            cx.subscribe(field, move |s, _, event: &InputEvent, cx| {
                s.agent_edited(i + 2, event, cx)
            })
            .detach();
        }
        if let Some(agent) = &saved {
            name.update(cx, |v, cx| v.set_value(agent.name().to_owned(), window, cx));
            command.update(cx, |v, cx| {
                v.set_value(agent.executable().display().to_string(), window, cx)
            });
            args.update(cx, |v, cx| {
                v.set_value(agent.arguments().join("\n"), window, cx)
            });
            models.update(cx, |v, cx| {
                v.set_value(agent.models().join("\n"), window, cx)
            });
            models.focus_handle(cx).focus(window, cx);
        } else {
            name.focus_handle(cx).focus(window, cx);
        }
        let private = saved.as_ref().is_some_and(LocalAgent::private_config);
        let hidden = saved
            .as_ref()
            .map_or_else(Vec::new, |agent| agent.hidden().to_vec());
        self.agent_form = Some(Form {
            maintenance: None,
            registry: None,
            saved,
            name,
            command,
            args,
            models,
            revision: 0,
            state: State::Editing,
            error: None,
            status: None,
            report: None,
            discovered_plan: None,
            profile: self
                .engine
                .archive()
                .map(|archive| archive.root().to_owned()),
            private,
            hidden,
            pending: None,
            scroll: ScrollHandle::new(),
        });
        cx.notify();
    }

    fn agent_edited(&mut self, field: usize, event: &InputEvent, cx: &mut Context<Self>) {
        let Some(form) = &mut self.agent_form else {
            return;
        };
        match event {
            InputEvent::Change => {
                if form.state == State::Paused {
                    return;
                }
                form.stop(State::Editing);
            }
            InputEvent::Focus if self.welcome.is_some() => {}
            _ => return,
        }
        if self.welcome.is_some() {
            // Keep the presets above the name and the instructions below models
            // reachable by keyboard, even as multi-line fields grow.
            match field {
                0 => form.scroll.scroll_to_top_of_item(0),
                3 => form.scroll.scroll_to_bottom(),
                _ => form.scroll.scroll_to_item(field + 2),
            }
        }
        cx.notify();
    }

    fn choose_preset(&mut self, preset: &Preset, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.agent_form else {
            return;
        };
        if form.state != State::Editing || form.registry.is_some() || !form.accepts_preset(cx) {
            return;
        }
        form.name
            .update(cx, |v, cx| v.set_value(preset.name, window, cx));
        form.command
            .update(cx, |v, cx| v.set_value(preset.command, window, cx));
        form.args.update(cx, |v, cx| {
            v.set_value(preset.arguments.join("\n"), window, cx)
        });
        form.name.focus_handle(cx).focus(window, cx);
        // Programmatic replacements do not emit InputEvent::Change.
        form.stop(State::Editing);
        cx.notify();
    }

    fn save_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.check_agent(None, window, cx);
    }

    fn show_agent_setup(&mut self, cli: login_shell::managed::Cli, cx: &mut Context<Self>) {
        let Some(form) = &mut self.agent_form else {
            return;
        };
        if form.state != State::Editing || form.maintenance.is_some() {
            return;
        }
        let manager = cx.new(|cx| Manager::begin(cli, cx));
        cx.subscribe(&manager, |this, source, event, cx| {
            if let Some(form) = &mut this.agent_form
                && form.maintenance.as_ref() == Some(&source)
            {
                match event {
                    MaintenanceEvent::Closed => form.maintenance = None,
                    MaintenanceEvent::Changed => {
                        form.error = None;
                        form.status = Some("Check the agent to sign in or list its models.".into());
                    }
                }
                cx.notify();
            }
        })
        .detach();
        form.maintenance = Some(manager);
        cx.notify();
    }

    fn duplicate_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.agent_form else {
            return;
        };
        if form.state != State::Editing {
            return;
        }
        let Some(saved) = form.saved.take() else {
            return;
        };
        let name = copy_name(saved.name(), &self.local_agents);
        form.stop(State::Editing);
        form.discovered_plan = None;
        form.name.update(cx, |v, cx| v.set_value(name, window, cx));
        form.name.focus_handle(cx).focus(window, cx);
        form.scroll.scroll_to_top_of_item(0);
        form.status = Some(
            "The copy gets its own threads. Change its name or arguments, such as a profile, or give it private folders, then add it."
                .into(),
        );
        cx.notify();
    }

    fn open_saved(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.agent_form.is_some() {
            return false;
        }
        let Some(agent) = self.local_agents.iter().find(|a| a.id() == id).cloned() else {
            return false;
        };
        self.open_agent(Some(agent), window, cx);
        true
    }

    /// Runs the saved command once, as Check agent does, after the path and
    /// arguments resolve to the same saved identity.
    fn test_agent(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_saved(id, window, cx) {
            self.check_agent(Some(Check::Status), window, cx);
        }
    }

    fn duplicate_saved(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.open_saved(id, window, cx) {
            self.duplicate_agent(window, cx);
        }
    }

    fn clear_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.agent_form else {
            return;
        };
        if form.state != State::Editing || form.registry.is_some() || form.saved.is_some() {
            return;
        }
        for field in [&form.name, &form.command] {
            field.update(cx, |v, cx| v.set_value("", window, cx));
        }
        for field in [&form.args, &form.models] {
            field.update(cx, |v, cx| v.set_value("", window, cx));
        }
        form.discovered_plan = None;
        form.private = false;
        form.hidden.clear();
        form.stop(State::Editing);
        form.name.focus_handle(cx).focus(window, cx);
        form.scroll.scroll_to_top_of_item(0);
        form.status = Some("Draft cleared. Choose a preset or enter a command.".into());
        cx.notify();
    }

    fn check_agent(&mut self, check: Option<Check>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = &mut self.agent_form else {
            return;
        };
        if form.state != State::Editing || form.registry.is_some() {
            return;
        }
        if check.is_some() && form.saved_off() {
            form.error = Some("Turn the agent on to run it.".into());
            cx.notify();
            return;
        }
        let command = form.command.read(cx).value().to_string();
        let name = form.name.read(cx).value().trim().to_owned();
        if check.is_none()
            && form.saved.is_none()
            && self
                .local_agents
                .iter()
                .any(|a| a.name().eq_ignore_ascii_case(&name))
        {
            form.error = Some("A local agent already uses this name.".into());
            cx.notify();
            return;
        }
        let arguments = match &form.saved {
            Some(agent) => agent.arguments().to_vec(),
            None => form
                .args
                .read(cx)
                .value()
                .lines()
                .map(str::to_owned)
                .collect(),
        };
        let saved = form.saved.as_ref().map(LocalAgent::id);
        let private = form.private;
        let profile = form.profile.clone();
        let models = form.model_ids(cx);
        let projects = self
            .spaces
            .iter()
            .map(|s| s.project.root.clone())
            .collect::<Vec<_>>();
        let revision = form.revision;
        let id = form.name.entity_id();
        let action = if check.is_some() {
            State::Probing(revision)
        } else {
            State::Checking(revision)
        };
        form.state = action;
        form.error = None;
        let signing_in = matches!(check, Some(Check::SignIn(_)));
        form.status = check.as_ref().map(|check| {
            match check {
                Check::Status => "Checking the agent’s capabilities…",
                Check::SignIn(_) => "Complete sign-in with the agent. It may open your browser.",
                Check::Models => "Reading models from the agent…",
            }
            .to_owned()
        });
        form.report = None;
        cx.notify();
        form.pending = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let program = resolve(&command, &projects)?;
                    let agent = LocalAgent::new(name, program, arguments, models)?
                        .with_private_config(private)?;
                    agent.check_policy()?;
                    if saved.is_some_and(|id| id != agent.id()) {
                        return Err("The command changed. Add it as a new agent.".to_owned());
                    }
                    let home = agent.config_home(profile.as_deref())?;
                    let found = match check {
                        None => None,
                        Some(check) => Some(acp::check(agent.executable(), agent.arguments(), home.as_deref(), check).await.map_err(|error| {
                            match error.kind() {
                                std::io::ErrorKind::NotADirectory if home.is_some() => "Globe couldn’t prepare this agent’s private folders. They must be folders that only you can open.",
                                std::io::ErrorKind::InvalidInput => "Sign-in methods changed. Check the agent again.",
                                std::io::ErrorKind::PermissionDenied => "Check that the CLI can run and that you’re signed in.",
                                _ if signing_in => "The agent could not sign in. Try signing in through its CLI.",
                                _ if agent.arguments() == globe_core::runtime::PI_RPC_ARGS => "Couldn’t start Pi RPC. Check the command and Pi version, then use /login in Pi.",
                                _ => "Couldn’t read ACP details. Check the command and sign-in, or enter IDs manually.",
                            }.to_owned()
                        })?)
                    };
                    Ok((agent, found))
                })
                .await;
            let _ = this.update_in(cx, |shell, w, cx| {
                let Some(current) = &mut shell.agent_form else {
                    return;
                };
                if current.name.entity_id() != id || current.state != action {
                    return;
                }
                current.state = State::Editing;
                current.pending = None;
                cx.notify();
                if current.revision != revision {
                    return;
                }
                match result {
                    Err(error) => current.error = Some(error),
                    Ok((agent, Some(mut report))) => {
                        if let Some(models) = report.models.take() {
                            current.discovered_plan = Some((agent.id(), models.plan));
                            current.add_models(models, w, cx);
                        } else {
                            current.status = Some(match report.auth {
                                Auth::SignedIn => "The agent reports that it’s signed in.",
                                Auth::NotRequired => "The agent doesn’t require sign-in.",
                                Auth::SignedOut if report.methods.is_empty() => "Sign in through the agent’s CLI, then try again.",
                                Auth::SignedOut => "Choose a sign-in method or use the agent’s CLI.",
                                Auth::Unknown if signing_in => "Sign-in finished. Use Find models to check access.",
                                Auth::Unknown => "ACP is available. The agent doesn’t report sign-in status.",
                            }.to_owned());
                            current.scroll.scroll_to_top_of_item(0);
                        }
                        current.report = Some(report);
                    },
                    Ok((mut agent, None)) => {
                        let plan = current.discovered_plan.as_ref()
                            .filter(|(id, _)| *id == agent.id())
                            .map_or_else(|| current.saved.as_ref().is_some_and(LocalAgent::supports_plan), |(_, plan)| *plan);
                        agent.set_plan_support(plan);
                        agent.set_hidden(current.hidden.clone());
                        if let Some(saved) = &current.saved {
                            let Some(entry) = shell.local_agents.iter_mut().find(|a| *a == saved)
                            else {
                                current.error =
                                    Some("The saved agent changed. Reopen its settings.".into());
                                return;
                            };
                            agent.set_enabled(saved.enabled());
                            if saved.models() == agent.models() {
                                agent.set_shared(saved.shared());
                            }
                            *entry = agent;
                        } else {
                            shell.local_agents.push(agent);
                        }
                        shell.agent_form = None;
                        shell.share_agents(cx);
                        if shell.server_view().is_none()
                            && (shell.welcome.is_some()
                                || shell.panel == Some(super::settings::Panel::Subscriptions))
                        {
                            w.focus(&shell.focus, cx);
                        }
                    }
                }
            });
        }));
    }

    fn share_agents(&mut self, cx: &mut Context<Self>) {
        cx.update_global(|catalog: &mut Catalog, _| {
            catalog.set_local_agents(self.local_agents.clone())
        });
        self.save();
        cx.notify();
    }

    fn agent_sharing(&self, index: usize, agent: &LocalAgent, cx: &Context<Self>) -> ui::Button {
        let shared = agent.shared();
        let label = if shared {
            "Stop sharing"
        } else {
            "Share agent"
        };
        let disabled = if self.agent_form.is_some() {
            Some("Finish the current setup first.".to_owned())
        } else if !shared && !agent.enabled() {
            Some("Turn the agent on first.".to_owned())
        } else if !shared {
            globe_core::policy::current()
                .require(globe_core::policy::Capability::Remote)
                .and_then(|()| agent.check_policy())
                .err()
        } else {
            None
        };
        button(format!("acp-share-{index}"), label)
            .name(format!("{label} · {}", agent.name()))
            .small()
            .selected(shared)
            .tip(if shared {
                "Stop new remote prompts. Running turns continue."
            } else {
                "Allow paired devices with agent control to run this command under your account."
            })
            .when_some(disabled, |b, reason| b.off(reason))
            .acts_on((agent.id(), label))
            .on_click(
                cx.listener(move |s, (id, _): &(String, &'static str), _, cx| {
                    if s.agent_form.is_none()
                        && let Some(agent) = s
                            .local_agents
                            .iter_mut()
                            .find(|a| a.id() == *id && a.shared() == shared)
                    {
                        agent.set_shared(!shared);
                        s.share_agents(cx);
                    }
                }),
            )
    }

    fn agent_switch(&self, index: usize, agent: &LocalAgent, cx: &Context<Self>) -> ui::Button {
        let on = agent.enabled();
        let label = if on { "Turn off" } else { "Turn on" };
        button(format!("acp-enable-{index}"), label)
            .name(format!("{label} · {}", agent.name()))
            .small()
            .tip(if on {
                "Keep its settings and threads. It won’t start or be shared until you turn it on."
            } else {
                "Let its threads start it again. Sharing stays off."
            })
            .when(self.agent_form.is_some(), |b| {
                b.off("Finish the current setup first.")
            })
            .acts_on((agent.id(), label))
            .on_click(
                cx.listener(move |s, (id, _): &(String, &'static str), _, cx| {
                    if s.agent_form.is_none()
                        && let Some(agent) = s
                            .local_agents
                            .iter_mut()
                            .find(|a| a.id() == *id && a.enabled() == on)
                    {
                        agent.set_enabled(!on);
                        s.share_agents(cx);
                    }
                }),
            )
    }

    pub(super) fn add_agent_button(&self, cx: &Context<Self>) -> ui::Button {
        let title = if self.agent_form.is_some() {
            "Resume setup"
        } else {
            "Add local agent"
        };
        button("add-acp", title)
            .tip("Use an installed ACP agent or Pi")
            .acts_on(self.agent_form.as_ref().map(|f| f.name.entity_id()))
            .on_click(cx.listener(|s, _, w, cx| s.add_agent(w, cx)))
    }

    pub(super) fn local_providers(&self, cx: &Context<Self>) -> Div {
        let label = div()
            .font_weight(FontWeight::SEMIBOLD)
            .text_size(px(15.))
            .child("Local agents");
        let mut pane = div()
            .debug_selector(|| "local-acp".into())
            .flex()
            .flex_col()
            .mb(px(18.))
            .gap(px(9.))
            .border_b_1()
            .border_color(ui::BORDER)
            .pb(px(18.))
            .text_size(px(13.));
        let top = div().flex().items_center().justify_between().child(label);
        if let Some(form) = self.editing_agent() {
            return pane
                .child(top)
                .child(self.agent_fields(form, cx))
                .child(self.agent_actions(form, cx));
        }
        pane = pane.child(top.when(self.welcome.is_none(), |row| {
            row.child(self.add_agent_button(cx).small())
        }));
        if self.welcome.is_none() && !self.local_agents.is_empty() {
            pane = pane.child(div().text_color(ui::MUTED).child(
                "Paired devices with agent control can run shared agents under your account. Each agent manages its own permissions. Changing its model list turns sharing off.",
            ));
        }
        for (i, agent) in self.local_agents.iter().enumerate() {
            pane = pane.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .child(div().truncate().child(agent.name().to_owned()))
                                    .when(agent.private_config(), |d| {
                                        d.child(div().text_color(ui::MUTED).child("Private folders"))
                                    })
                                    .when(!agent.enabled(), |d| {
                                        d.child(div().text_color(ui::MUTED).child("Off"))
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_ellipsis_middle()
                                    .text_color(ui::MUTED)
                                    .child(ui::path(agent.executable())),
                            ),
                    )
                    .when(self.welcome.is_none(), |row| {
                        row.child(self.agent_switch(i, agent, cx))
                            .child(self.agent_sharing(i, agent, cx))
                    })
                    .child(
                        button(format!("acp-test-{i}"), "Test")
                            .small()
                            .name(format!("Test {}", agent.name()))
                            .tip("Start the saved command once in a temporary folder and report sign-in and features. No prompt is sent.")
                            .when(!agent.enabled(), |b| b.off("Turn the agent on to test it."))
                            .when(self.agent_form.is_some(), |b| {
                                b.off("Finish the current setup first.")
                            })
                            .acts_on(agent.id())
                            .on_click(cx.listener(|s, id: &String, w, cx| s.test_agent(id, w, cx))),
                    )
                    .child(
                        button(format!("acp-duplicate-{i}"), "Duplicate")
                            .small()
                            .name(format!("Duplicate {}", agent.name()))
                            .tip("Add a copy with its own name and threads, such as a second profile")
                            .when(self.agent_form.is_some(), |b| {
                                b.off("Finish the current setup first.")
                            })
                            .acts_on(agent.id())
                            .on_click(
                                cx.listener(|s, id: &String, w, cx| s.duplicate_saved(id, w, cx)),
                            ),
                    )
                    .child(
                        button(format!("acp-models-{i}"), "Manage")
                            .small()
                            .name(format!("Manage {}", agent.name()))
                            .tip("Check sign-in, order models or duplicate this agent")
                            .when(self.agent_form.is_some(), |b| {
                                b.off("Finish the current setup first.")
                            })
                            .acts_on(agent.id())
                            .on_click(cx.listener(|s, id: &String, w, cx| {
                                s.open_saved(id, w, cx);
                            })),
                    )
                    .child(
                        button(("remove-acp", i), "Remove")
                            .small()
                            .quiet()
                            .tip(if agent.private_config() {
                                "Remove this configuration. Running turns continue. Its private folders stay, so adding it again keeps its sign-in."
                            } else {
                                "Remove this configuration. Running turns continue."
                            })
                            .when(
                                self.agent_form.as_ref().and_then(|f| f.saved.as_ref())
                                    == Some(agent),
                                |b| b.off("Finish editing this agent first."),
                            )
                            .acts_on(agent.id())
                            .on_click(cx.listener(|s, id: &String, _, cx| {
                                s.local_agents.retain(|a| a.id() != *id);
                                s.share_agents(cx);
                            })),
                    ),
            );
        }
        pane.when(self.welcome.is_none(), |pane| {
            pane.child(
                div()
                    .text_color(ui::MUTED)
                    .child("Add an installed ACP agent or Pi, then choose it in the model picker."),
            )
        })
    }

    pub(super) fn agent_fields(&self, form: &Form, cx: &Context<Self>) -> Stateful<Div> {
        let editor = div()
            .id("acp-editor")
            .debug_selector(|| "acp-editor".into())
            .flex()
            .flex_col()
            .gap(px(9.))
            .text_size(px(13.))
            .when(self.welcome.is_some(), |d| {
                d.min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&form.scroll)
            })
            .capture_action(|_: &IndentInline, w, cx| {
                cx.stop_propagation();
                w.focus_next(cx);
            })
            .capture_action(|_: &OutdentInline, w, cx| {
                cx.stop_propagation();
                w.focus_prev(cx);
            })
            .capture_action(cx.listener(|s, _: &Escape, w, cx| {
                cx.stop_propagation();
                s.pause_agent(w, cx);
            }));
        if let Some(browser) = &form.registry {
            return editor.child(browser.fields(form, cx));
        }
        let field = |label: &'static str, input: AnyElement| {
            div()
                .debug_selector(move || format!("acp-{label}"))
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(8.))
                .child(div().w(px(78.)).text_color(ui::MUTED).child(label))
                .child(div().flex_1().min_w_0().child(input))
        };
        let editing = form.editing_models();
        let can_fill = form.accepts_preset(cx);
        let presets = div()
            .flex()
            .flex_wrap()
            .gap(px(6.))
            .items_center()
            .child(div().text_color(ui::MUTED).child("Presets"))
            .children(PRESETS.iter().map(|preset| {
                let id = if preset.arguments == globe_core::runtime::opencode::ARGUMENTS {
                    "opencode-v2"
                } else {
                    preset.command
                };
                button(format!("acp-preset-{id}"), preset.name)
                    .name(format!("Fill in the {} command", preset.name))
                    .small()
                    .when(!can_fill, |b| b.off("Clear fields to choose a preset."))
                    .when(form.state != State::Editing, |b| {
                        b.off("Checking executable…")
                    })
                    .acts_on((id, (form.name.entity_id(), Serial(form.revision))))
                    .on_click(cx.listener(move |s, _, w, cx| s.choose_preset(preset, w, cx)))
            }))
            .children(form.registry_buttons(cx))
            .when(!form.blank(cx), |d| {
                d.child(
                    button("acp-clear", "Clear fields")
                        .small()
                        .quiet()
                        .tip("Empty this draft so a preset can fill it")
                        .when(form.state != State::Editing, |b| {
                            b.off("Finish the current check first.")
                        })
                        .acts_on((form.name.entity_id(), Serial(form.revision)))
                        .on_click(cx.listener(|s, _, w, cx| s.clear_agent(w, cx))),
                )
            });
        let check = button("check-acp", "Check agent")
            .small()
            .tip("Check the agent in a temporary folder. No prompt is sent.")
            .when(form.saved_off(), |b| b.off("Turn the agent on to run it."))
            .when(form.state != State::Editing, |b| {
                b.off("A check is running.")
            })
            .when(form.command.read(cx).value().is_empty(), |b| {
                b.off("Choose an executable first.")
            })
            .acts_on((form.name.entity_id(), Serial(form.revision)))
            .on_click(cx.listener(|s, _, w, cx| s.check_agent(Some(Check::Status), w, cx)));
        let warning = div()
            .flex_shrink_0()
            .line_height(px(18.))
            .when_some(form.preset(cx), |d, preset| {
                let setup = div().flex().flex_wrap().gap(px(8.)).items_center().mb(px(4.))
                    .child(button("acp-guide", "Setup guide ↗")
                        .name(format!("Open the {} setup guide", preset.name))
                        .small()
                        .acts_on(preset.guide)
                        .on_click(|url, _, cx| cx.open_url(url)));
                let setup=match preset.action {
                    Setup::Manage(cli) if login_shell::managed::Cli::supported()=>setup.child(
                        button("acp-manage-cli","Install or update…").small()
                            .when(form.maintenance.is_some() || form.state!=State::Editing, |b|b.off("Finish the current action first."))
                            .acts_on((cli.command(),form.name.entity_id()))
                            .on_click(cx.listener(move|s,_,_,cx|s.show_agent_setup(cli,cx)))),
                    Setup::Cursor if !editing=>{
                        let target=if form.command.read(cx).value()=="agent" {"cursor-agent"}else{"agent"};
                        setup.child(button("acp-cursor-alias",format!("Use {target} acp")).small()
                            .when(form.state!=State::Editing,|b|b.off("Finish the current action first."))
                            .acts_on((target,form.name.entity_id()))
                            .on_click(cx.listener(move|s,_,w,cx| {
                                if let Some(form)=&mut s.agent_form {
                                    form.command.update(cx,|v,cx|v.set_value(target,w,cx));
                                    form.stop(State::Editing);
                                    cx.notify();
                                }
                            })))
                    }
                    Setup::Copy(command)=>setup.child(
                        button("acp-copy-install","Copy install command").small().tip(command)
                            .acts_on(command)
                            .on_click(cx.listener(|s,command:&&'static str,_,cx|{
                                cx.write_to_clipboard(ClipboardItem::new_string((*command).into()));
                                if let Some(form)=&mut s.agent_form {
                                    form.error=None;
                                    form.status=Some("Copied. Review the command and run it in Terminal.".into());
                                    cx.notify();
                                }
                            }))),
                    _=>setup,
                };
                d.child(div().flex().flex_col().gap(px(6.)).mb(px(4.))
                    .child(div().flex_1().min_w_0().child(preset.setup))
                    .child(setup)
                    .children(form.maintenance.clone()))
            })
            .child(div().flex().gap(px(8.)).items_center()
                .child(div().flex_1().min_w_0().text_color(ui::WARNING)
                    .child("Only run commands you trust. The agent controls file and command access. Globe forwards permission requests it receives."))
                .child(check))
            .when_some(form.report.as_ref(), |d, report| {
                let pi = form.args.read(cx).value().lines().eq(globe_core::runtime::PI_RPC_ARGS.iter().copied());
                let mut features = vec![if pi { "Pi RPC" } else { "ACP v1" }];
                if report.images { features.push("Images"); }
                if report.resume { features.push("Resume"); }
                d.child(div().debug_selector(|| "acp-capabilities".into()).flex().flex_wrap().items_center().gap(px(6.)).mt(px(6.))
                    .child(div().text_color(ui::MUTED).child(features.join(" · ")))
                    .when(matches!(report.auth, Auth::SignedOut | Auth::Unknown), |d| d.children(
                        report.methods.iter().enumerate().map(|(index, method)| {
                            let method = method.clone();
                            button(format!("acp-sign-in-{index}"), format!("Sign in · {}", method.name()))
                                .small()
                                .tip("Run the agent’s sign-in flow. The agent may open your browser.")
                                .acts_on((form.name.entity_id(), (Serial(form.revision), Serial(index))))
                                .on_click(cx.listener(move |s, _, w, cx| {
                                    s.check_agent(Some(Check::SignIn(method.clone())), w, cx)
                                }))
                        })
                    )))
            });
        let instructions = div()
            .flex_shrink_0()
            .text_color(ui::MUTED)
            .child("One argument or model ID per line. Arguments are saved in plain text. Leave IDs blank for the agent’s current model. Find models runs the command in a temporary folder. It can run hooks or save a session. No prompt is sent.");
        editor
            .when(!editing, |d| d.child(presets.flex_shrink_0()))
            .when(editing, |d| d.child(
                div().flex().flex_shrink_0().items_center().gap(px(8.))
                    .child(div().flex_1().min_w_0().text_color(ui::MUTED)
                        .child("Existing threads stay tied to this command. Duplicate the agent to use a different command or profile."))
                    .child(button("duplicate-acp", "Duplicate")
                        .small()
                        .when(form.state != State::Editing, |b| b.off("Finish the current check first."))
                        .acts_on(form.name.entity_id())
                        .on_click(cx.listener(|s, _, w, cx| s.duplicate_agent(w, cx))))
            ))
            .child(warning)
            .child(field(
                "Name",
                Input::new(&form.name)
                    .readonly(editing)
                    .aria_label("Agent display name")
                    .w_full()
                    .into_any_element(),
            ))
            .child(field(
                "Executable",
                Input::new(&form.command)
                    .readonly(editing)
                    .aria_label("Agent executable")
                    .w_full()
                    .into_any_element(),
            ))
            .child(field(
                "Arguments",
                Textarea::new(&form.args)
                    .readonly(editing)
                    .aria_label("Agent arguments, one per line")
                    .w_full()
                    .into_any_element(),
            ))
            .child(field(
                "Model IDs",
                Textarea::new(&form.models)
                    .aria_label("Agent models, one per line")
                    .w_full()
                    .into_any_element(),
            ))
            .when_some(
                self.welcome.is_none().then(|| model_order(form, cx)).flatten(),
                |d, order| d.child(field("Order", order.into_any_element())),
            )
            .child(field("Folders", private_folders(form, cx).into_any_element()))
            .child(instructions)
    }

    pub(super) fn agent_actions(&self, form: &Form, cx: &Context<Self>) -> Div {
        if form.state == State::ReadingRegistry {
            return div()
                .flex()
                .items_center()
                .flex_shrink_0()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .text_color(ui::MUTED)
                        .child(form.status.clone().unwrap_or_default()),
                )
                .child(
                    button("acp-registry-stop", "Stop")
                        .small()
                        .acts_on((form.name.entity_id(), Serial(form.revision)))
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.cancel_registry_read();
                            cx.notify();
                        })),
                );
        }
        if let Some(browser) = &form.registry {
            return browser.actions(cx);
        }
        let checking = matches!(form.state, State::Checking(_));
        let finding = matches!(form.state, State::Probing(_));
        let save = if checking {
            "Checking…"
        } else if form.editing_models() {
            "Save models"
        } else {
            "Add agent"
        };
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .text_size(px(13.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .when_some(form.error.clone(), |d, error| {
                        d.debug_selector(|| "acp-error".into())
                            .text_color(ui::DANGER)
                            .child(error)
                    })
                    .when(form.error.is_none(), |d| {
                        d.text_color(ui::MUTED)
                            .child(form.status.clone().unwrap_or_else(|| "Esc keeps this draft. Saving won’t run the command.".into()))
                    }),
            )
            .child(if finding {
                button("stop-acp-models", "Stop")
                    .small()
                    .tip("Stop the current check and keep this draft")
                    .acts_on((form.name.entity_id(), Serial(form.revision)))
                    .on_click(cx.listener(|s, _, _, cx| {
                        if let Some(form) = &mut s.agent_form {
                            form.stop(State::Editing);
                            cx.notify();
                        }
                    }))
            } else {
                button("find-acp-models", "Find models")
                    .small()
                    .tip("Run this command in a temporary folder. The agent may run hooks or keep a session. No prompt is sent.")
                    .when(checking, |b| b.off("Checking executable…"))
                    .when(form.command.read(cx).value().is_empty(), |b| b.off("Choose an executable first."))
                    .when(form.saved_off(), |b| b.off("Turn the agent on to run it."))
                    .acts_on((form.name.entity_id(), Serial(form.revision)))
                    .on_click(cx.listener(|s, _, w, cx| s.check_agent(Some(Check::Models), w, cx)))
            })
            .child(
                button("cancel-acp", "Cancel")
                    .small()
                    .quiet()
                    .tip("Discard this setup")
                    .acts_on(form.name.entity_id())
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.agent_form = None;
                        w.focus(&s.focus, cx);
                        cx.notify();
                    })),
            )
            .child(
                button("save-acp", save)
                    .small()
                    .main()
                    .when(checking, |b| b.off("Checking executable…"))
                    .when(finding, |b| b.off("Stop the current check before saving."))
                    .acts_on((form.name.entity_id(), Serial(form.revision)))
                    .on_click(cx.listener(|s, _, w, cx| s.save_agent(w, cx))),
            )
    }
}

fn model_order(form: &Form, cx: &Context<Shell>) -> Option<Div> {
    let models = form.model_ids(cx);
    let last = models.len().checked_sub(1)?;
    Some(
        div()
            .debug_selector(|| "acp-model-order".into())
            .flex()
            .flex_col()
            .gap(px(4.))
            .children(models.iter().enumerate().map(|(i, model)| {
                let hidden = i > 0 && form.hidden.contains(model);
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(div().flex_1().min_w_0().truncate().child(model.clone()))
                    .when(i == 0, |d| {
                        d.child(
                            div()
                                .text_color(ui::MUTED)
                                .child("Starts threads that name no model"),
                        )
                    })
                    .when(hidden, |d| {
                        d.child(div().text_color(ui::MUTED).child("Hidden from the picker"))
                    })
                    .children(
                        [Step::First, Step::Up, Step::Down, Step::Remove]
                            .map(|step| model_button(form, i, last, model, step, cx)),
                    )
                    .child(hide_button(form, i, model, hidden, cx))
            })),
    )
}

/// What a private agent's folders are, and what they don't keep apart.
fn private_folders(form: &Form, cx: &Context<Shell>) -> Div {
    let toggle = button("acp-private", "Private folders")
        .small()
        .selected(form.private)
        .name(if form.private {
            "Stop using private folders"
        } else {
            "Use private folders"
        })
        .tip("Give this agent its own XDG config, data, state and cache folders. HOME stays the same. This is not a sandbox.")
        .when(!form.private && !form.speaks_acp(cx), |b| {
            b.off("Pi and OpenCode 2 keep their own folders.")
        })
        .when(form.state != State::Editing, |b| {
            b.off("Finish the current check first.")
        })
        .when(form.editing_models(), |b| {
            b.off("Part of this agent’s identity. Duplicate the agent to change it.")
        })
        .acts_on((form.name.entity_id(), Serial(form.revision)))
        .on_click(cx.listener(
            |s, (id, revision): &(EntityId, Serial), _, cx| {
                if let Some(form) = &mut s.agent_form
                    && form.name.entity_id() == *id
                    && form.revision == revision.0
                    && form.saved.is_none()
                    && form.state == State::Editing
                    && form.registry.is_none()
                {
                    form.private = !form.private;
                    form.stop(State::Editing);
                    cx.notify();
                }
            },
        ));
    let saved = form
        .saved
        .as_ref()
        .and_then(|agent| agent.config_home(form.profile.as_deref()).ok().flatten());
    let note = match (&saved, form.private, &form.profile) {
        (Some(home), _, _) => format!(
            "Uses config, data, state and cache in {}. Only a CLI that follows the XDG folders keeps its sign-in and sessions there.",
            ui::path(home)
        ),
        (None, true, Some(profile)) => format!(
            "Globe makes this agent’s folders in {} when it first runs. Only a CLI that follows the XDG folders keeps its sign-in and sessions there. Many keep them in your home folder anyway, especially on macOS.",
            ui::path(&profile.join("agents"))
        ),
        (None, true, None) => {
            "Globe can’t find its profile folder, so this agent can’t run with private folders."
                .into()
        }
        (None, false, _) => "Uses your usual XDG folders and sign-in.".into(),
    };
    div()
        .debug_selector(|| "acp-private-folders".into())
        .flex()
        .items_center()
        .gap(px(8.))
        .child(toggle)
        .child(div().flex_1().min_w_0().text_color(ui::MUTED).child(note))
}

fn hide_button(
    form: &Form,
    i: usize,
    model: &str,
    hidden: bool,
    cx: &Context<Shell>,
) -> ui::Button {
    let title = if hidden { "Show" } else { "Hide" };
    button(("acp-model-hide", i), title)
        .small()
        .quiet()
        .name(format!("{title} {model}"))
        .tip("Leave this model out of the picker. Threads that use it keep it.")
        .when(i == 0, |b| {
            b.off("The first model starts threads that name no model.")
        })
        .when(form.state != State::Editing, |b| {
            b.off("Finish the current check first.")
        })
        .acts_on((
            model.to_owned(),
            (form.name.entity_id(), Serial(form.revision)),
        ))
        .on_click(cx.listener(
            |s, (model, (id, revision)): &(String, (EntityId, Serial)), _, cx| {
                if let Some(form) = &mut s.agent_form
                    && form.name.entity_id() == *id
                    && form.revision == revision.0
                {
                    form.toggle_hidden(model, cx);
                    cx.notify();
                }
            },
        ))
}

fn model_button(
    form: &Form,
    i: usize,
    last: usize,
    model: &str,
    step: Step,
    cx: &Context<Shell>,
) -> ui::Button {
    let (id, title, name, edge) = match step {
        Step::First => (
            "acp-model-first",
            "Make first",
            format!("List {model} first"),
            i == 0,
        ),
        Step::Up => ("acp-model-up", "Up", format!("Move {model} up"), i == 0),
        Step::Down => (
            "acp-model-down",
            "Down",
            format!("Move {model} down"),
            i == last,
        ),
        Step::Remove => (
            "acp-model-remove",
            "Remove",
            format!("Remove {model}"),
            false,
        ),
    };
    button((id, i), title)
        .small()
        .quiet()
        .name(name)
        .when(step == Step::First, |b| {
            b.tip("Threads that name no model start with the first model")
        })
        .when(edge, |b| {
            b.off(if step == Step::Down {
                "Already last."
            } else {
                "Already first."
            })
        })
        .when(form.state != State::Editing, |b| {
            b.off("Finish the current check first.")
        })
        .acts_on((
            model.to_owned(),
            (form.name.entity_id(), Serial(form.revision)),
        ))
        .on_click(cx.listener(
            move |s, (model, (id, revision)): &(String, (EntityId, Serial)), w, cx| {
                if let Some(form) = &mut s.agent_form
                    && form.name.entity_id() == *id
                    && form.revision == revision.0
                {
                    form.arrange_model(model, step, w, cx);
                    cx.notify();
                }
            },
        ))
}

#[cfg(test)]
mod tests {
    use super::{Step, arrange, copy_name, resolve};
    use globe_engine::models::LocalAgent;
    use std::path::PathBuf;
    #[test]
    fn an_agent_path_is_an_executable_and_never_a_project_path() {
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("assistant");
        globe_testing::script(&program, "#!/bin/sh\nexit 1\n");
        let path = program.to_str().unwrap();
        assert_eq!(resolve(path, &[]).unwrap(), program.canonicalize().unwrap());
        assert!(resolve(path, &[dir.path().canonicalize().unwrap()]).is_err());
        assert!(resolve("./assistant", &[]).is_err());
        assert!(resolve("/bin", &[PathBuf::from("/tmp")]).is_err());
    }

    #[test]
    fn model_order_moves_one_id_and_ignores_edges_and_stale_ids() {
        let list = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
        let mut models = list(&["a", "b", "c"]);
        assert!(arrange(&mut models, "c", Step::First));
        assert_eq!(models, list(&["c", "a", "b"]));
        assert!(arrange(&mut models, "c", Step::Down));
        assert_eq!(models, list(&["a", "c", "b"]));
        assert!(arrange(&mut models, "b", Step::Up));
        assert_eq!(models, list(&["a", "b", "c"]));
        for (id, step) in [
            ("a", Step::First),
            ("a", Step::Up),
            ("c", Step::Down),
            ("gone", Step::Remove),
        ] {
            assert!(!arrange(&mut models, id, step));
        }
        assert_eq!(models, list(&["a", "b", "c"]));
        assert!(arrange(&mut models, "b", Step::Remove));
        assert_eq!(models, list(&["a", "c"]));
    }

    #[test]
    fn a_copy_name_is_new_short_and_valid() {
        let agent = |name: &str| {
            LocalAgent::new(name.into(), PathBuf::from("/bin/sh"), vec![], vec![]).unwrap()
        };
        let agents = [agent("Work"), agent("work 2"), agent("GPT4")];
        assert_eq!(copy_name("Work", &agents), "Work 3");
        assert_eq!(copy_name("Work 2", &agents), "Work 3");
        assert_eq!(copy_name("GPT4", &agents), "GPT4 2");
        let long = "é".repeat(60);
        let copy = copy_name(&long, &agents);
        assert!(copy.len() <= 120 && copy.ends_with(" 2"));
        LocalAgent::new(copy, PathBuf::from("/bin/sh"), vec![], vec![]).unwrap();
    }
}

#[cfg(test)]
mod integration {
    use super::Shell;
    use crate::{
        accounts::Provider,
        models::Catalog,
        shell::{
            settings::Panel,
            tests::{click, first_run::launch, setup},
        },
        spaces::Settings,
    };
    use globe_core::session::{Ask, ItemContent, Outcome, TurnState};
    use globe_engine::{
        engine::ThreadHandle,
        models::{LocalAgent, Model},
    };
    use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
    use std::{
        path::Path,
        time::{Duration, Instant},
    };

    fn wait(
        shell: &Entity<Shell>,
        w: &mut VisualTestContext,
        ready: impl Fn(&Shell, &gpui::App) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(90);
        while !shell.read_with(w, |s, cx| ready(s, cx)) {
            assert!(Instant::now() < deadline, "ACP editor or agent timed out");
            w.executor().advance_clock(Duration::from_millis(24));
            std::thread::sleep(Duration::from_millis(12));
            w.run_until_parked();
        }
        w.run_until_parked();
    }

    #[gpui::test]
    fn acp_registry_refresh_is_manual_and_keeps_local_results_on_failure(cx: &mut TestAppContext) {
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1100.), px(880.)));
        let (send, requests) = async_channel::bounded(1);
        w.update(|window, cx| {
            cx.set_global(super::browse::TestRegistry(send));
            shell.update(cx, |s, cx| s.open_panel(Panel::Subscriptions, window, cx));
        });
        w.run_until_parked();
        click(w, "add-acp");
        click(w, "refresh");
        w.run_until_parked();
        assert!(requests.is_empty());
        let index = |name| {
            serde_json::json!({"version":"1.0.0", "agents":[
                {"id":"search-agent", "name":name, "version":"1.2.3", "description":"Example",
                    "distribution":{"npx":{"package":"example@1.2.3",
                        "args":["--untrusted"],"env":{"KEY":"private"}}}},
                {"id":"other", "name":"Other", "version":"1.0", "description":"Other",
                    "distribution":{"uvx":{"package":"other==1.2.3"}}}
            ]})
            .to_string()
            .into_bytes()
        };
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("registry.json");
        std::fs::write(&file, index("Local")).unwrap();
        click(w, "acp-registry-open");
        w.simulate_path_prompt_response(|_| Some(vec![file.clone()]));
        w.run_until_parked();
        w.simulate_input("search-agent");
        w.run_until_parked();
        assert!(requests.is_empty());
        click(w, "acp-registry-refresh");
        requests
            .try_recv()
            .unwrap()
            .try_send(Ok(b"invalid private reply".to_vec()))
            .unwrap();
        w.run_until_parked();
        assert!(w.debug_bounds("acp-error").is_some());
        shell.read_with(w, |s, _| {
            let error = s.editing_agent().unwrap().error.as_deref().unwrap();
            assert!(!error.contains("private"));
        });
        assert!(w.debug_bounds("acp-registry-details-1").is_none());
        click(w, "acp-registry-details-0");
        click(w, "acp-registry-use-name");
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert_eq!(form.name.read(cx).value(), "Local");
        });
        click(w, "acp-registry-refresh");
        assert!(requests.is_empty());
        click(w, "cancel-acp");
        click(w, "add-acp");
        click(w, "acp-registry-refresh");
        requests
            .try_recv()
            .unwrap()
            .try_send(Ok(index("Online")))
            .unwrap();
        w.run_until_parked();
        w.simulate_input("search-agent");
        w.run_until_parked();
        click(w, "acp-registry-refresh");
        requests
            .try_recv()
            .unwrap()
            .try_send(Ok(index("Updated")))
            .unwrap();
        w.run_until_parked();
        assert!(w.debug_bounds("acp-registry-details-1").is_none());
        click(w, "acp-registry-details-0");
        click(w, "acp-registry-use-name");
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert_eq!(form.name.read(cx).value(), "Updated");
            assert!(form.command.read(cx).value().is_empty());
            assert!(form.args.read(cx).value().is_empty());
            assert!(form.models.read(cx).value().is_empty());
            assert!(s.local_agents.is_empty());
            assert!(cx.global::<Catalog>().local_agents().is_empty());
        });
    }

    #[gpui::test]
    fn acp_registry_stop_edits_and_navigation_cancel_the_pending_refresh(cx: &mut TestAppContext) {
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1100.), px(880.)));
        let (send, requests) = async_channel::bounded(1);
        w.update(|window, cx| {
            cx.set_global(super::browse::TestRegistry(send));
            shell.update(cx, |s, cx| s.open_panel(Panel::Subscriptions, window, cx));
        });
        w.run_until_parked();
        click(w, "add-acp");
        click(w, "acp-registry-refresh");
        let stopped = requests.try_recv().unwrap();
        click(w, "acp-registry-refresh");
        assert!(requests.is_empty());
        click(w, "acp-registry-stop");
        w.run_until_parked();
        assert!(stopped.is_closed());

        click(w, "acp-registry-refresh");
        let left = requests.try_recv().unwrap();
        click(w, "done");
        w.update(|window, cx| {
            shell.update(cx, |s, cx| s.open_panel(Panel::Subscriptions, window, cx));
        });
        w.run_until_parked();
        assert!(left.is_closed());
        click(w, "acp-registry-refresh");
        let edited = requests.try_recv().unwrap();
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.editing_agent()
                    .unwrap()
                    .name
                    .update(cx, |field, cx| field.replace_all("Draft", window, cx));
            })
        });
        w.run_until_parked();
        assert!(edited.is_closed());
        assert!(w.debug_bounds("save-acp").is_some());
        shell.read_with(w, |s, cx| {
            assert_eq!(s.editing_agent().unwrap().name.read(cx).value(), "Draft");
            assert!(s.local_agents.is_empty());
        });
    }

    #[gpui::test]
    fn acp_registry_review_only_fills_the_name_and_saves_a_private_local_program(
        cx: &mut TestAppContext,
    ) {
        let profile = tempfile::tempdir().unwrap();
        let program = profile.path().join("my agent");
        let marker = profile.path().join("started");
        globe_testing::script(&program, "#!/bin/sh\ntouch \"$(dirname \"$0\")/started\"\n");
        let path = profile.path().join("registry.json");
        let binary = serde_json::json!({
            "archive":"https://registry.test/agent", "cmd":program,
            "args":["--untrusted"], "env":{"TOKEN":"private"}
        });
        let snapshot = serde_json::json!({"version":"1.0.0","agents":[
            {"id":"another","name":"Another","version":"1.2.3","description":"Unrelated",
                "distribution":{"uvx":{"package":"another==1.2.3"}}},
            {"id":"example-agent","name":"Example Agent","version":"1.2.3",
                "description":"ACP Registry test agent","authors":["Example Authors"],
                "distribution":{
                    "binary":{"darwin-aarch64":binary,"linux-x86_64":binary},
                    "npx":{"package":"@example/acp@1.2.3","args":["--untrusted"]}
                }}
        ]});
        std::fs::write(&path, snapshot.to_string()).unwrap();
        cx.update(crate::initialize);
        let (shell, w) = launch(cx, profile.path().join("spaces.json"));
        click(w, "add-acp");
        click(w, "acp-registry-open");
        w.simulate_path_prompt_response(|_| None);
        w.run_until_parked();
        assert!(w.debug_bounds("save-acp").is_some());
        click(w, "acp-registry-open");
        w.simulate_path_prompt_response(|options| {
            assert!(options.files && !options.directories && !options.multiple);
            Some(vec![path.clone()])
        });
        w.run_until_parked();
        assert!(w.debug_bounds("acp-registry-details-1").is_some());
        assert!(w.debug_bounds("save-acp").is_none());
        w.simulate_input("authors");
        w.run_until_parked();
        assert!(w.debug_bounds("acp-registry-details-1").is_none());
        click(w, "acp-registry-details-0");
        click(w, "acp-registry-back");
        click(w, "acp-registry-details-0");
        click(w, "acp-registry-use-name");
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert_eq!(form.name.read(cx).value(), "Example Agent");
            assert!(form.command.read(cx).value().is_empty());
            assert!(form.args.read(cx).value().is_empty());
            assert!(form.models.read(cx).value().is_empty());
            assert!(s.local_agents.is_empty());
        });
        w.simulate_input(program.to_str().unwrap());
        click(w, "acp-registry-open");
        assert!(!w.did_prompt_for_paths());
        click(w, "save-acp");
        wait(&shell, w, |s, _| s.agent_form.is_none());
        shell.read_with(w, |s, _| {
            let [agent] = s.local_agents.as_slice() else {
                panic!("expected one local agent")
            };
            assert_eq!(agent.name(), "Example Agent");
            assert_eq!(agent.executable(), program.canonicalize().unwrap());
            assert!(agent.arguments().is_empty());
            assert!(!agent.shared());
        });
        assert!(!marker.exists());
    }

    #[gpui::test]
    fn welcome_acp_presets_keep_edits_and_never_run_the_program(cx: &mut TestAppContext) {
        let profile = tempfile::tempdir().unwrap();
        let file = profile.path().join("spaces.json");
        let program = profile.path().join("test agent");
        let marker = profile.path().join("started");
        globe_testing::script(&program, "#!/bin/sh\ntouch \"$(dirname \"$0\")/started\"\n");
        cx.update(crate::initialize);
        let (shell, w) = launch(cx, file.clone());
        w.simulate_resize(size(px(720.), px(460.)));
        w.run_until_parked();
        assert!(w.debug_bounds("what-leaves").is_some());
        click(w, "add-acp");
        w.run_until_parked();
        let card = w.debug_bounds("welcome-card").unwrap();
        let editor = w.debug_bounds("acp-editor").unwrap();
        for id in ["save-acp", "cancel-acp"] {
            let action = w.debug_bounds(id).unwrap();
            assert!(action.top() >= editor.bottom() && action.bottom() <= card.bottom());
        }
        assert!(w.debug_bounds("welcome-next").is_none());
        for (preset, name, command, arguments) in [
            ("acp-preset-fx", "fx", "fx", "acp"),
            ("acp-preset-agy", "Antigravity", "agy", "acp"),
            ("acp-preset-opencode", "OpenCode", "opencode", "acp"),
            (
                "acp-preset-opencode-v2",
                "OpenCode 2",
                "opencode",
                "serve\n--hostname=127.0.0.1\n--port=0",
            ),
            ("acp-preset-cursor-agent", "Cursor", "cursor-agent", "acp"),
            ("acp-preset-grok", "Grok Build", "grok", "agent\nstdio"),
            ("acp-preset-muse", "Muse Code", "muse", "acp"),
            ("acp-preset-pi", "Pi", "pi", "--mode\nrpc\n--no-approve"),
            (
                "acp-preset-copilot",
                "GitHub Copilot",
                "copilot",
                "--acp\n--stdio",
            ),
            (
                "acp-preset-kiro-cli",
                "Kiro",
                "kiro-cli",
                "acp\n--agent-engine=v3\n--auth-method=cli",
            ),
        ] {
            click(w, preset);
            w.run_until_parked();
            shell.read_with(w, |s, cx| {
                let form = s.editing_agent().unwrap();
                assert_eq!(form.name.read(cx).value(), name);
                assert_eq!(form.command.read(cx).value(), command);
                assert_eq!(form.args.read(cx).value(), arguments);
                assert!(form.models.read(cx).value().is_empty());
                assert!(cx.global::<Catalog>().local_agents().is_empty());
            });
        }
        w.simulate_keystrokes("enter secondary-a");
        w.simulate_input("./agent");
        click(w, "acp-preset-fx");
        click(w, "save-acp");
        w.run_until_parked();
        assert!(w.debug_bounds("acp-error").is_some());
        w.simulate_keystrokes("escape");
        assert!(w.debug_bounds("acp-editor").is_none());
        w.simulate_keystrokes("enter escape");
        w.run_until_parked();
        click(w, "add-acp");
        w.run_until_parked();
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert_eq!(form.command.read(cx).value(), "./agent");
            assert_eq!(form.name.read(cx).value(), "Kiro");
            assert!(s.local_agents.is_empty());
        });
        w.simulate_keystrokes("tab secondary-a");
        w.simulate_input(program.to_str().unwrap());
        w.simulate_keystrokes("tab tab");
        w.simulate_input("alpha");
        w.simulate_keystrokes("enter");
        w.simulate_input("beta");
        w.run_until_parked();
        assert!(w.debug_bounds("acp-error").is_none());
        assert!(w.debug_bounds("acp-editor").is_some());
        let models = w.debug_bounds("acp-Model IDs").unwrap();
        let editor = w.debug_bounds("acp-editor").unwrap();
        assert!(
            models.top() >= editor.top() && models.bottom() <= editor.bottom(),
            "focused model field {models:?} must stay inside {editor:?}"
        );
        // Private folders, Check agent, Find models, Save.
        w.simulate_keystrokes("tab tab tab tab enter");
        w.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").unwrap(),
        });
        w.run_until_parked();
        assert!(w.debug_bounds("acp-editor").is_none());
        assert!(w.debug_bounds("what-leaves").is_some());
        let expected = LocalAgent::new(
            "Kiro".into(),
            program.canonicalize().unwrap(),
            vec![
                "acp".into(),
                "--agent-engine=v3".into(),
                "--auth-method=cli".into(),
            ],
            vec!["alpha".into(), "beta".into()],
        )
        .unwrap();
        shell.read_with(w, |_, cx| {
            assert_eq!(
                cx.global::<Catalog>().local_agents(),
                std::slice::from_ref(&expected)
            );
        });
        w.simulate_keystrokes("enter");
        click(w, "welcome-skip");
        w.run_until_parked();
        assert!(w.debug_bounds("welcome").is_none());
        let saved = Settings::load(&file).unwrap();
        assert_eq!(saved.local_agents, [expected]);
        assert_ne!(saved.projects[0].profile.model.provider, Provider::Acp);
        assert!(!marker.exists());
    }

    #[gpui::test]
    fn discovering_models_of_a_saved_command_preserves_manual_ids_and_thread_identity(
        cx: &mut TestAppContext,
    ) {
        let profile = tempfile::tempdir().unwrap();
        let program = profile.path().join("copilot");
        globe_testing::script(
            &program,
            r#"#!/bin/sh
set -eu
[ "$#" = 2 ] && [ "$1" = '--acp' ] && [ "$2" = '--stdio' ] || exit 32
[ "$PWD" != "$(dirname "$0")" ] || exit 33
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"auth":{"status":{}}},"authMethods":[{"id":"login","name":"Account"}]}}'
IFS= read -r msg
case "$msg" in
    *'"method":"auth/status"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"state":"unauthenticated"}}';;
    *'"method":"authenticate"'*)
        echo '{"jsonrpc":"2.0","id":1,"result":{}}'
        IFS= read -r msg
        echo '{"jsonrpc":"2.0","id":2,"result":{"state":"authenticated"}}';;
    *'"method":"session/new"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"test","modes":{"currentModeId":"plan","availableModes":[{"id":"plan","name":"Plan"}]},"models":{"currentModelId":"current","availableModels":[{"modelId":"saved"},{"modelId":"fast"}]}}}';;
    *) exit 34;;
esac
"#,
        );
        cx.executor().allow_parking();
        cx.update(crate::initialize);
        let (shell, w) = launch(cx, profile.path().join("spaces.json"));
        w.simulate_resize(size(px(960.), px(800.)));
        w.run_until_parked();
        click(w, "add-acp");
        click(w, "acp-preset-copilot");
        w.simulate_keystrokes("tab secondary-a");
        w.simulate_input(program.to_str().unwrap());
        w.simulate_keystrokes("tab tab");
        w.simulate_input("saved");
        click(w, "save-acp");
        wait(&shell, w, |s, _| s.agent_form.is_none());
        let saved = shell.read_with(w, |s, _| s.local_agents[0].clone());
        click(w, "acp-models-0");
        click(w, "check-acp");
        wait(&shell, w, |s, _| {
            s.editing_agent().unwrap().state == super::State::Editing
        });
        assert!(w.debug_bounds("acp-capabilities").is_some());
        click(w, "acp-sign-in-0");
        wait(&shell, w, |s, _| {
            s.editing_agent().unwrap().state == super::State::Editing
        });
        shell.read_with(w, |s, _| {
            let report = s.editing_agent().unwrap().report.as_ref().unwrap();
            assert_eq!(report.auth, super::Auth::SignedIn);
        });
        assert!(w.debug_bounds("acp-sign-in-0").is_none());
        click(w, "find-acp-models");
        wait(&shell, w, |s, _| {
            s.editing_agent().unwrap().state == super::State::Editing
        });
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert_eq!(form.error, None);
            assert_eq!(form.models.read(cx).value(), "saved\ncurrent\nfast");
            assert_eq!(
                cx.global::<Catalog>().local_agents(),
                std::slice::from_ref(&saved)
            );
        });
        click(w, "save-acp");
        wait(&shell, w, |s, _| s.agent_form.is_none());
        shell.read_with(w, |s, cx| {
            assert_eq!(s.local_agents.len(), 1);
            assert_eq!(s.local_agents[0].id(), saved.id());
            assert_eq!(s.local_agents, cx.global::<Catalog>().local_agents());
            let mut expected = LocalAgent::new(
                "GitHub Copilot".into(),
                program.canonicalize().unwrap(),
                vec!["--acp".into(), "--stdio".into()],
                vec!["saved".into(), "current".into(), "fast".into()],
            )
            .unwrap();
            expected.set_plan_support(true);
            assert_eq!(s.local_agents[0], expected);
        });
        click(w, "acp-models-0");
        click(w, "duplicate-acp");
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert_eq!(form.name.read(cx).value(), "GitHub Copilot 2");
        });
        w.simulate_keystrokes("secondary-a");
        w.simulate_input("Work Copilot");
        click(w, "save-acp");
        wait(&shell, w, |s, _| s.agent_form.is_none());
        shell.read_with(w, |s, _| {
            assert_eq!(s.local_agents.len(), 2);
            assert_eq!(s.local_agents[0].id(), saved.id());
            assert_ne!(s.local_agents[1].id(), saved.id());
            assert_eq!(s.local_agents[1].models(), s.local_agents[0].models());
            assert!(!s.local_agents[1].supports_plan());
        });
    }

    #[gpui::test]
    fn saved_agent_rows_test_duplicate_and_order_models_without_retargeting_threads(
        cx: &mut TestAppContext,
    ) {
        let profile = tempfile::tempdir().unwrap();
        let program = profile.path().join("assistant");
        let runs = profile.path().join("runs");
        globe_testing::script(
            &program,
            r#"#!/bin/sh
set -eu
echo run >> "$(dirname "$0")/runs"
[ "$PWD" != "$(dirname "$0")" ] || exit 33
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1,"agentCapabilities":{"auth":{"status":{}},"promptCapabilities":{"image":true}}}}'
IFS= read -r msg
case "$msg" in
    *'"method":"auth/status"'*) echo '{"jsonrpc":"2.0","id":1,"result":{"state":"authenticated"}}';;
    *) exit 34;;
esac
"#,
        );
        cx.executor().allow_parking();
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1200.), px(1000.)));
        let saved = LocalAgent::new(
            "Work".into(),
            program.canonicalize().unwrap(),
            vec!["acp".into()],
            vec!["alpha".into(), "beta".into(), "gamma".into()],
        )
        .unwrap();
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.local_agents.push(saved.clone());
                s.share_agents(cx);
                s.open_panel(Panel::Subscriptions, window, cx);
            })
        });
        w.run_until_parked();
        assert!(!runs.exists(), "showing the list must not run the agent");

        click(w, "acp-test-0");
        wait(&shell, w, |s, _| {
            s.editing_agent()
                .is_some_and(|f| f.state == super::State::Editing && f.report.is_some())
        });
        assert!(w.debug_bounds("acp-capabilities").is_some());
        shell.read_with(w, |s, _| {
            let form = s.editing_agent().unwrap();
            assert_eq!(form.error, None);
            let report = form.report.as_ref().unwrap();
            assert_eq!(report.auth, super::Auth::SignedIn);
            assert!(report.images);
        });
        assert_eq!(std::fs::read_to_string(&runs).unwrap(), "run\n");

        click(w, "acp-model-first-2");
        w.run_until_parked();
        click(w, "acp-model-down-1");
        w.run_until_parked();
        click(w, "acp-model-remove-2");
        w.run_until_parked();
        click(w, "acp-model-up-0");
        w.run_until_parked();
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert_eq!(form.models.read(cx).value(), "gamma\nbeta");
            assert!(form.status.as_deref().unwrap().contains("gamma"));
            assert!(form.report.is_none());
            assert_eq!(
                cx.global::<Catalog>().local_agents(),
                std::slice::from_ref(&saved)
            );
        });
        click(w, "save-acp");
        wait(&shell, w, |s, _| s.agent_form.is_none());
        shell.read_with(w, |s, cx| {
            let [agent] = s.local_agents.as_slice() else {
                panic!("expected one local agent")
            };
            assert_eq!(agent.id(), saved.id());
            assert_eq!(agent.models(), ["gamma", "beta"]);
            let catalog = cx.global::<Catalog>();
            assert_eq!(catalog.local_agents(), s.local_agents);
            let unset = Model {
                provider: Provider::Acp,
                id: None,
                backend: Some(saved.id()),
            };
            assert_eq!(catalog.settle(&unset).id.as_deref(), Some("gamma"));
        });

        click(w, "acp-duplicate-0");
        w.run_until_parked();
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert!(form.saved.is_none());
            assert_eq!(form.name.read(cx).value(), "Work 2");
            assert_eq!(form.args.read(cx).value(), "acp");
            assert_eq!(form.models.read(cx).value(), "gamma\nbeta");
        });
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let form = s.agent_form.as_ref().unwrap();
                form.args
                    .update(cx, |v, cx| v.set_value("acp\n--profile=home", window, cx));
            })
        });
        w.run_until_parked();
        click(w, "save-acp");
        wait(&shell, w, |s, _| s.agent_form.is_none());
        shell.read_with(w, |s, cx| {
            let [first, copy] = s.local_agents.as_slice() else {
                panic!("expected the original and its copy")
            };
            assert_eq!(first.id(), saved.id());
            assert_ne!(copy.id(), saved.id());
            assert_eq!(copy.name(), "Work 2");
            assert_eq!(copy.executable(), saved.executable());
            assert_eq!(copy.arguments(), ["acp", "--profile=home"]);
            assert_eq!(copy.models(), ["gamma", "beta"]);
            assert!(!copy.shared());
            assert_eq!(cx.global::<Catalog>().local_agents(), s.local_agents);
        });
        assert_eq!(std::fs::read_to_string(&runs).unwrap(), "run\n");

        click(w, "add-acp");
        click(w, "acp-preset-fx");
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let form = s.agent_form.as_ref().unwrap();
                form.models
                    .update(cx, |v, cx| v.set_value("custom", window, cx));
            })
        });
        w.run_until_parked();
        click(w, "acp-preset-pi");
        shell.read_with(w, |s, cx| {
            assert_eq!(s.editing_agent().unwrap().command.read(cx).value(), "fx");
        });
        click(w, "acp-clear");
        w.run_until_parked();
        assert!(w.debug_bounds("acp-clear").is_none());
        click(w, "acp-preset-pi");
        w.run_until_parked();
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert_eq!(form.name.read(cx).value(), "Pi");
            assert_eq!(form.command.read(cx).value(), "pi");
            assert!(form.models.read(cx).value().is_empty());
            assert_eq!(s.local_agents.len(), 2);
        });
    }

    #[gpui::test]
    fn sharing_an_agent_is_individual_reversible_and_does_not_run_it(cx: &mut TestAppContext) {
        let profile = tempfile::tempdir().unwrap();
        let program = profile.path().join("agent");
        let marker = profile.path().join("started");
        globe_testing::script(&program, "#!/bin/sh\ntouch \"$(dirname \"$0\")/started\"\n");
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1100.), px(820.)));
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                for name in ["Work", "Personal"] {
                    s.local_agents.push(
                        LocalAgent::new(name.into(), program.clone(), vec![], vec![]).unwrap(),
                    );
                }
                s.share_agents(cx);
                s.open_panel(Panel::Subscriptions, window, cx);
            })
        });
        w.run_until_parked();
        for expected in [true, false] {
            click(w, "acp-share-0");
            w.run_until_parked();
            shell.read_with(w, |s, cx| {
                assert_eq!(s.local_agents[0].shared(), expected);
                assert!(!s.local_agents[1].shared());
                assert_eq!(s.local_agents, cx.global::<Catalog>().local_agents());
            });
        }
        assert!(!marker.exists());
    }

    #[gpui::test]
    fn acp_setup_ignores_a_check_after_an_edit_or_escape(cx: &mut TestAppContext) {
        let profile = tempfile::tempdir().unwrap();
        let program = profile.path().join("agent");
        globe_testing::script(&program, "#!/bin/sh\nexit 1\n");
        cx.update(crate::initialize);
        let (shell, w) = launch(cx, profile.path().join("spaces.json"));
        click(w, "add-acp");
        click(w, "acp-preset-fx");
        w.simulate_keystrokes("tab secondary-a");
        w.simulate_input(program.to_str().unwrap());
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.save_agent(window, cx);
                let form = s.editing_agent().unwrap();
                form.name
                    .update(cx, |v, cx| v.replace_all("custom", window, cx));
            })
        });
        w.run_until_parked();
        shell.read_with(w, |s, cx| {
            assert!(s.local_agents.is_empty());
            assert_eq!(s.editing_agent().unwrap().name.read(cx).value(), "custom");
        });
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.save_agent(window, cx);
                s.pause_agent(window, cx);
            })
        });
        w.run_until_parked();
        click(w, "welcome-next");
        click(w, "welcome-skip");
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                s.open_panel(Panel::Subscriptions, window, cx);
            })
        });
        w.run_until_parked();
        click(w, "add-acp");
        shell.read_with(w, |s, cx| {
            assert!(cx.global::<Catalog>().local_agents().is_empty());
            assert_eq!(s.editing_agent().unwrap().name.read(cx).value(), "custom");
        });
        click(w, "cancel-acp");
        click(w, "add-acp");
        click(w, "acp-preset-agy");
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert_eq!(form.command.read(cx).value(), "agy");
            assert_eq!(form.args.read(cx).value(), "acp");
        });
    }

    fn select_agent<'a>(
        cx: &'a mut TestAppContext,
        project: &Path,
        script: impl AsRef<Path>,
    ) -> (Entity<Shell>, &'a mut VisualTestContext, ThreadHandle) {
        let node = std::env::var("T3_NODE").expect("absolute path to Node");
        let program = script.as_ref().canonicalize().unwrap();
        select_program(cx, project, node, program.display().to_string(), None)
    }

    /// With `private`, Globe saves threads there, and the agent gets private
    /// folders and is checked before it is added.
    fn select_program<'a>(
        cx: &'a mut TestAppContext,
        project: &Path,
        executable: String,
        arguments: String,
        private: Option<&Path>,
    ) -> (Entity<Shell>, &'a mut VisualTestContext, ThreadHandle) {
        cx.executor().allow_parking();
        let root = project.canonicalize().unwrap();
        let (shell, w) = setup(cx);
        w.simulate_resize(size(px(1260.), px(840.)));
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                if let Some(storage) = private {
                    s.use_storage(storage.to_owned(), window, cx);
                }
                s.open_folders(vec![root.clone()], window, cx);
                s.open_panel(Panel::Subscriptions, window, cx);
            })
        });
        w.run_until_parked();
        click(w, "add-acp");
        w.run_until_parked();
        w.update(|window, cx| {
            shell.update(cx, |s, cx| {
                let form = s.agent_form.as_ref().unwrap();
                form.name
                    .update(cx, |v, cx| v.set_value("Local Replay", window, cx));
                form.command
                    .update(cx, |v, cx| v.set_value(executable, window, cx));
                form.args
                    .update(cx, |v, cx| v.set_value(arguments, window, cx));
                form.models
                    .update(cx, |v, cx| v.set_value("multi-turn", window, cx));
            })
        });
        w.run_until_parked();
        if private.is_some() {
            click(w, "acp-private");
            w.run_until_parked();
            click(w, "check-acp");
            wait(&shell, w, |s, _| {
                let form = s.editing_agent().unwrap();
                if let Some(error) = form.error.as_deref() {
                    panic!("{error}");
                }
                form.report.is_some()
            });
        }
        click(w, "save-acp");
        wait(&shell, w, |s, _| {
            if let Some(error) = s.agent_form.as_ref().and_then(|f| f.error.as_deref()) {
                panic!("{error}");
            }
            !s.local_agents.is_empty()
        });
        let id = shell.read_with(w, |s, cx| {
            assert_eq!(s.local_agents, cx.global::<Catalog>().local_agents());
            s.local_agents[0].id()
        });
        click(w, "done");
        w.run_until_parked();
        w.simulate_keystrokes("secondary-shift-m");
        w.simulate_input("multi-turn");
        w.run_until_parked();
        let selector = Box::leak(format!("model-{id}-multi-turn").into_boxed_str());
        let model = w.debug_bounds(selector).expect("local agent model");
        w.simulate_click(model.center(), Modifiers::default());
        w.run_until_parked();
        if w.debug_bounds("model-picker").is_some() {
            w.simulate_keystrokes("escape");
        }
        w.run_until_parked();
        let handle = shell.read_with(w, |s, cx| {
            let space = &s.spaces[s.active];
            let chat = space.threads[space.selected].read(cx);
            let handle = s.engine.thread(chat.id()).unwrap();
            let provider = handle.read(|t| t.choice().clone());
            assert_eq!(provider.provider, Provider::Acp);
            assert_eq!(provider.backend.as_ref(), Some(&id));
            assert_eq!(handle.read(|t| t.record().project.clone()), root);
            handle
        });
        assert!(w.debug_bounds("toggle-plan").is_none());
        (shell, w, handle)
    }

    fn switch_agent(shell: &Entity<Shell>, w: &mut VisualTestContext) {
        w.update(|window, cx| {
            shell.update(cx, |s, cx| s.open_panel(Panel::Subscriptions, window, cx))
        });
        w.run_until_parked();
        click(w, "acp-enable-0");
        w.run_until_parked();
        click(w, "done");
        w.run_until_parked();
    }

    fn type_prompt(chat: &Entity<crate::chat::Chat>, w: &mut VisualTestContext, text: &str) {
        w.update(|window, cx| chat.update(cx, |c, cx| c.focus_draft(window, cx)));
        w.simulate_keystrokes("secondary-a backspace");
        w.simulate_input(text);
        w.run_until_parked();
    }

    fn selected_chat(
        shell: &Entity<Shell>,
        w: &mut VisualTestContext,
    ) -> Entity<crate::chat::Chat> {
        shell.read_with(w, |s, _| {
            let space = &s.spaces[s.active];
            space.threads[space.selected].clone()
        })
    }

    /// Answers every prompt, and holds one that says `hold` until `release` exists.
    const HELD: &str = r#"#!/bin/sh
set -eu
log="$(dirname "$0")"
echo run >> "$log/runs"
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","models":{"currentModelId":"multi-turn"}}}'
while IFS= read -r msg; do
    case "$msg" in
        *'"method":"session/prompt"'*)
            id=$(printf '%s\n' "$msg" | sed -n 's/^{"id":\([0-9][0-9]*\),.*/\1/p')
            echo "$id" >> "$log/prompts"
            case "$msg" in
                *hold*) while ! test -e release; do kill -0 $PPID 2>/dev/null || exit 1; sleep 0.01; done;;
            esac
            echo '{"jsonrpc":"2.0","id":'"$id"',"result":{"stopReason":"end_turn"}}';;
    esac
done
"#;

    #[gpui::test]
    fn an_agent_that_is_off_keeps_its_thread_and_starts_nothing_until_turned_on(
        cx: &mut TestAppContext,
    ) {
        let project = tempfile::tempdir().unwrap();
        let installed = tempfile::tempdir().unwrap();
        let program = installed.path().join("assistant");
        globe_testing::script(&program, HELD);
        let (shell, w, handle) = select_program(
            cx,
            project.path(),
            program.display().to_string(),
            String::new(),
            None,
        );
        let id = handle.read(|t| t.choice().backend.clone()).unwrap();
        let chat = selected_chat(&shell, w);
        let lines = |name: &str| {
            std::fs::read_to_string(installed.path().join(name))
                .unwrap_or_default()
                .lines()
                .count()
        };

        switch_agent(&shell, w);
        shell.read_with(w, |s, cx| {
            let [agent] = s.local_agents.as_slice() else {
                panic!("expected one local agent")
            };
            assert!(!agent.enabled());
            assert_eq!(agent.id(), id);
            assert_eq!(agent.models(), ["multi-turn"]);
            let catalog = cx.global::<Catalog>();
            assert_eq!(catalog.local_agents(), s.local_agents);
            assert!(
                catalog
                    .groups()
                    .iter()
                    .all(|g| g.backend.as_ref() != Some(&id))
            );
        });
        type_prompt(&chat, w, "hello");
        click(w, "send");
        wait(&shell, w, |_, _| handle.read(|t| t.error().is_some()));
        handle.read(|t| {
            let error = t.error().unwrap();
            assert!(error.contains("Local Replay is turned off"), "{error}");
            assert_eq!(t.choice().backend.as_ref(), Some(&id));
        });
        assert_eq!(lines("runs"), 0, "an agent that is off never starts");

        switch_agent(&shell, w);
        shell.read_with(w, |s, _| {
            assert!(s.local_agents[0].enabled());
            assert!(!s.local_agents[0].shared());
        });
        type_prompt(&chat, w, "hold first");
        click(w, "send");
        wait(&shell, w, |_, _| {
            lines("prompts") == 1 && handle.read(|t| t.busy())
        });
        type_prompt(&chat, w, "second");
        click(w, "queue");
        w.run_until_parked();
        handle.read(|t| assert_eq!(t.queue().len(), 1));

        // The queued prompt would start its turn on the same agent. Turning the
        // agent off first keeps it back.
        switch_agent(&shell, w);
        std::fs::write(project.path().join("release"), "").unwrap();
        wait(&shell, w, |_, _| handle.read(|t| !t.busy()));
        w.executor().advance_clock(Duration::from_millis(500));
        w.run_until_parked();
        handle.read(|t| {
            assert_eq!(t.queue().len(), 1);
            assert!(t.queue().paused());
        });
        assert_eq!(lines("prompts"), 1, "the queued prompt never went out");
        assert_eq!(lines("runs"), 1);
    }

    /// Writes where each run keeps its configuration, then answers one prompt.
    const PRIVATE: &str = r#"#!/bin/sh
set -eu
printf '%s\n' "${XDG_CONFIG_HOME-}" >> "$(dirname "$0")/seen"
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","models":{"currentModelId":"multi-turn"}}}'
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}'
IFS= read -r msg
"#;

    #[gpui::test]
    fn private_folders_are_the_same_for_checks_and_threads_and_each_copy_gets_its_own(
        cx: &mut TestAppContext,
    ) {
        let project = tempfile::tempdir().unwrap();
        let storage = tempfile::tempdir().unwrap();
        let installed = tempfile::tempdir().unwrap();
        let program = installed.path().join("assistant");
        globe_testing::script(&program, PRIVATE);
        let (shell, w, handle) = select_program(
            cx,
            project.path(),
            program.display().to_string(),
            String::new(),
            Some(storage.path()),
        );
        let seen = || -> Vec<String> {
            std::fs::read_to_string(installed.path().join("seen"))
                .unwrap_or_default()
                .lines()
                .map(str::to_owned)
                .collect()
        };
        let config = |s: &Shell, agent: &LocalAgent| {
            let root = s.engine.archive().unwrap().root().to_owned();
            let home = agent.config_home(Some(root.as_path())).unwrap().unwrap();
            assert_eq!(home, root.join("agents").join(agent.id()));
            home.join("config").display().to_string()
        };
        let (agent, folder) = shell.read_with(w, |s, _| {
            let agent = s.local_agents[0].clone();
            let folder = config(s, &agent);
            (agent, folder)
        });
        assert!(agent.private_config());
        assert_eq!(
            seen(),
            std::slice::from_ref(&folder),
            "the check used the private folders"
        );

        let chat = selected_chat(&shell, w);
        type_prompt(&chat, w, "Start");
        click(w, "send");
        wait(&shell, w, |_, _| {
            handle.read(|t| {
                if let Some(error) = t.error() {
                    panic!("{error}");
                }
                !t.busy() && !t.record().session.turns().is_empty()
            })
        });
        assert_eq!(
            seen(),
            [folder.clone(), folder.clone()],
            "the thread used them too"
        );

        w.update(|window, cx| {
            shell.update(cx, |s, cx| s.open_panel(Panel::Subscriptions, window, cx))
        });
        w.run_until_parked();
        click(w, "acp-models-0");
        w.run_until_parked();
        assert!(w.debug_bounds("acp-private-folders").is_some());
        click(w, "acp-private");
        w.run_until_parked();
        shell.read_with(w, |s, _| {
            assert!(
                s.editing_agent().unwrap().private,
                "a saved agent keeps its folders"
            );
        });
        click(w, "duplicate-acp");
        w.run_until_parked();
        shell.read_with(w, |s, cx| {
            let form = s.editing_agent().unwrap();
            assert!(form.saved.is_none() && form.private);
            assert_eq!(form.name.read(cx).value(), "Local Replay 2");
        });
        click(w, "check-acp");
        wait(&shell, w, |s, _| {
            s.editing_agent()
                .is_some_and(|f| f.state == super::State::Editing && f.report.is_some())
        });
        click(w, "save-acp");
        wait(&shell, w, |s, _| s.agent_form.is_none());
        let copy = shell.read_with(w, |s, _| {
            let [first, copy] = s.local_agents.as_slice() else {
                panic!("expected the agent and its copy")
            };
            assert_eq!(first.id(), agent.id());
            assert!(copy.private_config());
            assert_ne!(copy.id(), agent.id());
            config(s, copy)
        });
        assert_ne!(copy, folder);
        assert_eq!(seen(), [folder.clone(), folder, copy]);
    }

    #[gpui::test]
    #[ignore = "uses T3_NODE and T3_REPLAY_AGENT with the offline T3 fixture"]
    fn local_agent_runs_from_the_native_model_picker(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (shell, w, handle) = select_agent(
            cx,
            folder.path(),
            std::env::var_os("T3_REPLAY_AGENT").expect("absolute path to the T3 replay fixture"),
        );
        for (i, expected) in [
            "first fixture turn complete",
            "second fixture turn complete",
        ]
        .into_iter()
        .enumerate()
        {
            w.simulate_input("Start this fixture");
            click(w, "send");
            wait(&shell, w, |_, _| {
                handle.read(|t| {
                    if let Some(e) = t.error() {
                        panic!("replay: {e}");
                    }
                    let turns = t.record().session.turns();
                    turns.len() > i && !t.busy() && matches!(turns[i].state, TurnState::Finished(_))
                })
            });
            handle.read(|t| {
                let turn = &t.record().session.turns()[i];
                assert_eq!(turn.state, TurnState::Finished(Outcome::Completed));
                assert!(turn.items.iter().any(
                    |item| matches!(&item.content,ItemContent::Text(text) if text == expected)
                ));
            });
        }
    }

    #[gpui::test]
    fn local_session_reports_context_and_supplies_slash_commands_and_skills(
        cx: &mut TestAppContext,
    ) {
        let project = tempfile::tempdir().unwrap();
        let installed = tempfile::tempdir().unwrap();
        let program = installed.path().join("assistant");
        globe_testing::script(
            &program,
            r#"#!/bin/sh
set -eu
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":0,"result":{"protocolVersion":1}}'
IFS= read -r msg
echo '{"jsonrpc":"2.0","id":1,"result":{"sessionId":"s","models":{"currentModelId":"multi-turn"}}}'
IFS= read -r msg
cat <<'JSON'
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"available_commands_update","availableCommands":[{"name":"review","description":"Review changes"},{"name":"$explain","description":"Explain a change"}]}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"usage_update","used":1000,"size":2000}}}
{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Ready"}}}}
{"jsonrpc":"2.0","id":2,"result":{"stopReason":"end_turn"}}
JSON
IFS= read -r msg
"#,
        );
        let (shell, w, handle) = select_program(
            cx,
            project.path(),
            program.display().to_string(),
            String::new(),
            None,
        );
        w.simulate_input("Start");
        click(w, "send");
        wait(&shell, w, |_, _| {
            handle.read(|t| {
                if let Some(error) = t.error() {
                    panic!("{error}");
                }
                !t.busy() && !t.record().session.turns().is_empty()
            })
        });
        assert!(w.debug_bounds("context").is_some());
        let chat = shell.read_with(w, |s, _| {
            let space = &s.spaces[s.active];
            space.threads[space.selected].clone()
        });
        for (query, expected) in [("/rev", "/review "), ("Please $exp", "Please $explain ")] {
            w.simulate_input(query);
            w.run_until_parked();
            assert!(w.debug_bounds("mention-0").is_some(), "{query}");
            w.simulate_keystrokes("tab");
            assert_eq!(
                chat.read_with(w, |chat, cx| chat.draft_text(cx)).as_deref(),
                Some(expected)
            );
            w.simulate_keystrokes("secondary-a backspace");
        }
    }

    #[gpui::test]
    #[ignore = "uses T3_NODE and T3's generated ACP schemas"]
    fn form_answers_and_permission_decisions_have_separate_wires(cx: &mut TestAppContext) {
        let folder = tempfile::tempdir().unwrap();
        let (shell, w, handle) = select_agent(
            cx,
            folder.path(),
            globe_testing::t3_script("verify-acp-form.mjs"),
        );
        let chat = shell.read_with(w, |s, _| {
            let space = &s.spaces[s.active];
            space.threads[space.selected].clone()
        });
        w.simulate_input("Check the release");
        click(w, "send");
        let waiting = |question| {
            handle.read(|t| {
                if let Some(error) = t.error() {
                    panic!("ACP agent: {error}");
                }
                t.record()
                    .session
                    .requests()
                    .first()
                    .is_some_and(|r| matches!(r.ask, Ask::Question { .. }) == question)
            })
        };
        wait(&shell, w, |_, _| waiting(true));
        w.executor().advance_clock(Duration::from_millis(700));
        w.run_until_parked();
        w.simulate_input("Keep this for later");
        click(w, "acp-field-0");
        w.simulate_input("Café 42");
        click(w, "choice-1-1");
        w.run_until_parked();
        assert!(w.debug_bounds("acp-error").is_none());
        assert_eq!(
            chat.read_with(w, |chat, cx| chat.draft_text(cx)).as_deref(),
            Some("Keep this for later")
        );
        w.simulate_keystrokes("secondary-enter");
        wait(&shell, w, |_, _| waiting(false));
        w.executor().advance_clock(Duration::from_millis(700));
        w.run_until_parked();
        assert!(w.debug_bounds("acp-field-0").is_none());
        w.simulate_keystrokes("secondary-d");
        wait(&shell, w, |_, _| handle.read(|t| !t.busy()));
        handle.read(|t| {
            let [turn] = t.record().session.turns() else {
                panic!("unexpected follow-up prompt");
            };
            assert_eq!(turn.state, TurnState::Finished(Outcome::Completed));
            assert!(turn.items.iter().any(
                |item| matches!(&item.content,ItemContent::Text(text) if text == "Typed answers checked. Tool denied.")
            ));
        });
        assert_eq!(
            chat.read_with(w, |chat, cx| chat.draft_text(cx)).as_deref(),
            Some("Keep this for later")
        );
    }
}
