mod panel;
use super::*;
use globe_core::{
    credentials::{self, Agent, Config},
    policy,
};
use gpui_component::input::{InputEvent, InputState};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[derive(Default)]
pub(super) struct Manager {
    pub(super) config: Option<Config>,
    pub(super) edit: Option<Edit>,
    pending: Option<Task<()>>,
    checking: Option<Check>,
    revision: usize,
    error: Option<String>,
}

struct Check {
    cancelled: Arc<AtomicBool>,
    _job: Task<()>,
}

impl Drop for Check {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
    }
}

pub(super) enum Edit {
    Provider {
        original: Option<String>,
        name: Entity<InputState>,
        account: Entity<InputState>,
    },
    Bind {
        project: String,
        label: String,
        agent: Agent,
        provider: String,
        reference: Entity<InputState>,
        verified: bool,
    },
    Remove(String),
}

impl Secrets {
    pub(in crate::shell) fn cancel_provider_edit(&mut self) {
        let state = &mut self.providers;
        state.edit = None;
        state.checking = None;
        state.error = None;
        state.revision += 1;
    }
}

impl Shell {
    pub(in crate::shell) fn open_secret_providers(&mut self, cx: &mut Context<Self>) {
        self.load_secret_providers(None, cx);
    }

    fn load_secret_providers(&mut self, change: Option<Config>, cx: &mut Context<Self>) {
        let state = &mut self.secrets.providers;
        if state.pending.is_some() {
            return;
        }
        let Some(root) = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
        else {
            state.config = None;
            state.error = Some("Select a local Globe profile to manage 1Password accounts.".into());
            cx.notify();
            return;
        };
        state.error = None;
        state.revision += 1;
        let expected = if change.is_some() {
            state.config.clone()
        } else {
            state.config = None;
            None
        };
        let job = cx.background_spawn(async move {
            if let Some(change) = change {
                change.save(
                    &root,
                    expected
                        .as_ref()
                        .ok_or("Load this profile before editing it.")?,
                )?;
                Ok(change)
            } else {
                Config::read(&root)
            }
        });
        state.pending = Some(cx.spawn(async move |this, cx| {
            let result = job.await;
            let _ = this.update(cx, |s, cx| {
                let state = &mut s.secrets.providers;
                state.pending = None;
                match result {
                    Ok(profile) => {
                        state.config = Some(profile);
                        state.edit = None;
                    }
                    Err(why) => state.error = Some(why.into()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn edit_secret_provider(
        &mut self,
        original: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.secrets.providers;
        let Some(config) = &state.config else { return };
        if state.pending.is_some() {
            return;
        }
        let name = cx.new(|cx| {
            let mut input = InputState::new(w, cx).placeholder("Provider name");
            if let Some(value) = &original {
                input.set_value(value.clone(), w, cx);
            }
            input
        });
        let account = cx.new(|cx| {
            let mut input = InputState::new(w, cx)
                .masked(true)
                .context_menu(false)
                .placeholder("my.1password.com");
            if let Some(value) = original
                .as_ref()
                .and_then(|old| config.providers().get(old))
            {
                input.set_value(value.clone(), w, cx);
            }
            input
        });
        name.focus_handle(cx).focus(w, cx);
        state.edit = Some(Edit::Provider {
            original,
            name,
            account,
        });
        state.error = None;
        state.revision += 1;
        self.page_scroll.set_offset(Point::default());
        cx.notify();
    }

    fn bind_secret_provider(
        &mut self,
        project: &str,
        agent: Agent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &mut self.secrets.providers;
        let Some(profile) = &state.config else {
            return;
        };
        let Some(space) = self
            .spaces
            .get(self.active)
            .filter(|space| space_id(&space.project.root) == project)
        else {
            return;
        };
        if state.pending.is_some() || policy::current().driver(agent.driver()).is_err() {
            return;
        }
        let existing = profile.binding(project, agent);
        let Some(provider) = existing
            .map(|e| &e.provider)
            .or_else(|| profile.providers().keys().next())
        else {
            return;
        };
        let reference = cx.new(|cx| {
            let mut value = InputState::new(w, cx)
                .masked(true)
                .context_menu(false)
                .placeholder("op://vault/item/field")
                .validate(|s, _| s.len() <= 1024 && !s.contains(['\0', '\r', '\n']));
            if let Some(field) = existing {
                value.set_value(field.reference.clone(), w, cx);
            }
            value
        });
        cx.subscribe(&reference, |s, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let state = &mut s.secrets.providers;
                if let Some(Edit::Bind {
                    reference,
                    verified,
                    ..
                }) = &mut state.edit
                    && input == *reference
                {
                    *verified = false;
                    state.checking = None;
                    state.error = None;
                    cx.notify();
                }
            }
        })
        .detach();
        reference.focus_handle(cx).focus(w, cx);
        state.edit = Some(Edit::Bind {
            project: project.to_owned(),
            label: space.project.name(),
            agent,
            provider: provider.clone(),
            reference,
            verified: false,
        });
        state.error = None;
        state.revision += 1;
        self.page_scroll.set_offset(Point::default());
        cx.notify();
    }

    fn save_secret_provider(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.secrets.providers;
        if state.pending.is_some() || state.checking.is_some() {
            return;
        }
        let Some(mut next) = state.config.clone() else {
            return;
        };
        let result = match &state.edit {
            Some(Edit::Provider {
                original,
                name,
                account,
            }) => {
                let name = name.read(cx).value();
                let account = account.read(cx).value();
                if let Some(previous) = original {
                    next.edit(previous, name.trim(), account.trim())
                } else {
                    next.add(name.trim(), account.trim())
                }
            }
            Some(Edit::Bind {
                project,
                agent,
                provider,
                reference,
                ..
            }) => {
                if self
                    .spaces
                    .get(self.active)
                    .is_none_or(|s| space_id(&s.project.root) != *project)
                    || policy::current().driver(agent.driver()).is_err()
                {
                    Err("The project or provider changed. Reload Secrets.")
                } else {
                    next.bind(project, *agent, provider, reference.read(cx).value().trim())
                }
            }
            Some(Edit::Remove(name)) => {
                next.remove(name);
                Ok(())
            }
            None => return,
        };
        match result {
            Ok(()) => self.load_secret_providers(Some(next), cx),
            Err(why) => {
                state.error = Some(why.into());
                cx.notify();
            }
        }
    }

    fn verify_secret_provider(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.secrets.providers;
        if state.pending.is_some() || state.checking.is_some() {
            return;
        }
        let Some(Edit::Bind {
            provider,
            reference,
            verified,
            ..
        }) = &mut state.edit
        else {
            return;
        };
        let Some(account) = state
            .config
            .as_ref()
            .and_then(|profile| profile.providers().get(provider))
            .cloned()
        else {
            return;
        };
        let Some(root) = self
            .preferences
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
        else {
            return;
        };
        *verified = false;
        state.error = None;
        let field = reference.read(cx).value().trim().to_owned();
        if let Err(why) = credentials::check_reference(&field) {
            state.error = Some(why.into());
            cx.notify();
            return;
        }
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = cancelled.clone();
        let name = provider.clone();
        let test = cx.background_executor().is_test();
        let check = cx.background_spawn(async move {
            if test {
                return Err("1Password is disabled in tests.");
            }
            one_password::read(
                Some((&root, &name, &account)),
                &field,
                &flag,
                credentials::TIMEOUT,
            )
            .and_then(|value| credentials::check_key(value.as_bytes()))
        });
        let pending = cancelled.clone();
        let job = cx.spawn(async move |this, cx| {
            let result = check.await;
            let _ = this.update(cx, |s, cx| {
                let state = &mut s.secrets.providers;
                if !state
                    .checking
                    .as_ref()
                    .is_some_and(|check| Arc::ptr_eq(&check.cancelled, &pending))
                {
                    return;
                }
                state.checking = None;
                if let Some(Edit::Bind { verified, .. }) = &mut state.edit {
                    *verified = result.is_ok();
                    state.error = result.err().map(String::from);
                }
                cx.notify();
            });
        });
        state.checking = Some(Check {
            cancelled,
            _job: job,
        });
        cx.notify();
    }
}
