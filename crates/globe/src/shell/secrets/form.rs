use super::*;
use gpui_component::input::{InputEvent, InputState};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(super) struct Form {
    pub(super) fields: Vec<Entry>,
    pub(super) allow_files: bool,
    pub(super) error: Option<String>,
}

pub(super) enum Entry {
    Input {
        state: Entity<InputState>,
        reference: bool,
        provider: Option<String>,
    },
    Reading(Read),
    Ready(Secret),
}

pub(super) struct Read {
    stopped: Arc<AtomicBool>,
    _job: Task<()>,
}

impl Drop for Read {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
    }
}

impl Form {
    pub(super) fn new(request: &Request, window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let fields: Vec<_> = (0..request.fields.as_ref().map_or(1, Vec::len))
            .map(|_| Entry::input(false, window, cx))
            .collect();
        if let Some(Entry::Input { state, .. }) = fields.first() {
            state.focus_handle(cx).focus(window, cx);
        }
        Self {
            fields,
            allow_files: false,
            error: None,
        }
    }

    pub(super) fn blocked(&self, request: &Request, cx: &App) -> Option<&'static str> {
        let mut any = false;
        for (i, entry) in self.fields.iter().enumerate() {
            match entry {
                Entry::Reading(_) => return Some("Wait for 1Password to finish."),
                Entry::Input { state, .. } if state.read(cx).text().len() == 0 => {
                    if !request
                        .fields
                        .as_ref()
                        .and_then(|fields| fields.get(i))
                        .is_some_and(|field| field.optional == Some(true))
                    {
                        return Some("Enter the required values.");
                    }
                }
                Entry::Input {
                    reference: true, ..
                } => return Some("Choose Read once to use this field."),
                _ => any = true,
            }
        }
        if !any {
            return Some("Enter at least one value.");
        }
        if request.delivery() == Delivery::File && !self.allow_files {
            return Some("Allow the agent’s commands to read the files first.");
        }
        None
    }
}

impl Entry {
    fn input(reference: bool, window: &mut Window, cx: &mut Context<Shell>) -> Self {
        let state = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .context_menu(false)
                .placeholder(if reference {
                    "op://vault/item/field"
                } else {
                    "Private value"
                })
                .validate(move |text, _| {
                    text.len() <= if reference { 1024 } else { MAX_SECRET_BYTES }
                        && !text.contains(['\0', '\r', '\n'])
                })
        });
        cx.subscribe(&state, |s, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                // Masking blocks copy and cut. Reset the private editor's undo stack too.
                input.update(cx, |field, cx| {
                    field.set_readonly(true, cx);
                    field.set_readonly(false, cx);
                });
                if let Some(Pending {
                    stage: Stage::Editing(form),
                    ..
                }) = &mut s.secrets.pending
                {
                    form.error = None;
                    form.allow_files = false;
                }
                cx.notify();
            }
        })
        .detach();
        Self::Input {
            state,
            reference,
            provider: None,
        }
    }

    pub(super) fn take(self, cx: &App) -> Option<Secret> {
        match self {
            Self::Input {
                state,
                reference: false,
                ..
            } => Secret::new(state.read(cx).text().to_string().into_bytes()).ok(),
            Self::Ready(value) => Some(value),
            _ => None,
        }
    }
}

impl Shell {
    pub(super) fn secret_source(
        &mut self,
        id: &str,
        index: usize,
        reference: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Pending {
            stage: Stage::Editing(form),
            ..
        }) = self.secrets.pending.as_mut().filter(|p| p.id == id)
        else {
            return;
        };
        let Some(entry) = form.fields.get_mut(index) else {
            return;
        };
        *entry = Entry::input(reference, w, cx);
        if let Entry::Input { state, .. } = entry {
            state.focus_handle(cx).focus(w, cx);
        }
        form.error = None;
        form.allow_files = false;
        if reference {
            self.open_secret_providers(cx);
        }
        cx.notify();
    }

    pub(super) fn select_secret_provider(
        &mut self,
        id: &str,
        index: usize,
        input: EntityId,
        name: Option<String>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Pending {
            stage: Stage::Editing(form),
            ..
        }) = self.secrets.pending.as_mut().filter(|p| p.id == id)
        else {
            return;
        };
        let Some(Entry::Input {
            state,
            reference: true,
            provider,
        }) = form.fields.get_mut(index)
        else {
            return;
        };
        if input != state.entity_id() {
            return;
        }
        *provider = name;
        form.allow_files = false;
        form.error = None;
        state.focus_handle(cx).focus(w, cx);
        cx.notify();
    }

    pub(super) fn secret_read(
        &mut self,
        id: &str,
        index: usize,
        input: EntityId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.refresh_secrets(cx);
        let Some(p) = self.secrets.pending.as_ref().filter(|p| p.id == id) else {
            return;
        };
        if !self.active_secret_thread(&p.scope, cx) {
            return;
        }
        let Some(Pending {
            stage: Stage::Editing(form),
            deadline,
            ..
        }) = &mut self.secrets.pending
        else {
            return;
        };
        let Some(entry) = form.fields.get_mut(index) else {
            return;
        };
        let Entry::Input {
            state,
            reference: true,
            provider,
        } = entry
        else {
            return;
        };
        if state.entity_id() != input || state.read(cx).text().len() == 0 {
            return;
        }
        let chosen = provider.clone();
        let account = if let Some(name) = &chosen {
            let Some(account) = self
                .secrets
                .providers
                .config
                .as_ref()
                .and_then(|profile| profile.providers().get(name))
            else {
                form.error = Some("Choose a configured 1Password account.".into());
                cx.notify();
                return;
            };
            let Some(root) = self.preferences.as_deref().and_then(Path::parent) else {
                return;
            };
            Some((root.to_owned(), name.clone(), account.clone()))
        } else {
            None
        };
        let reference = state.read(cx).value();
        let ticket = id.to_owned();
        let deadline = *deadline;
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let current = stopped.clone();
        let test = cx.background_executor().is_test();
        form.error = None;
        form.allow_files = false;
        let job = cx.spawn_in(w, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    if test {
                        return Err("1Password is disabled in tests.");
                    }
                    let selected = account
                        .as_ref()
                        .map(|(root, name, id)| (root.as_path(), name.as_str(), id.as_str()));
                    one_password::read(
                        selected,
                        &reference,
                        &stop,
                        deadline.saturating_duration_since(Instant::now()),
                    )
                })
                .await;
            let _ = this.update_in(cx, |s, w, cx| {
                s.refresh_secrets(cx);
                let Some(Pending {
                    stage: Stage::Editing(form),
                    ..
                }) = s.secrets.pending.as_mut().filter(|p| p.id == ticket)
                else {
                    return;
                };
                let Some(entry) = form.fields.get_mut(index) else {
                    return;
                };
                if !matches!(entry, Entry::Reading(read) if Arc::ptr_eq(&read.stopped,&current)) {
                    return;
                };
                *entry = match result {
                    Ok(secret) => Entry::Ready(secret),
                    Err(error) => {
                        form.error = Some(error.into());
                        let mut input = Entry::input(true, w, cx);
                        if let Entry::Input { provider, .. } = &mut input {
                            *provider = chosen;
                        }
                        input
                    }
                };
                cx.notify();
            });
        });
        *entry = Entry::Reading(Read { stopped, _job: job });
        cx.notify();
    }
}
