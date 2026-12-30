use super::{Chat, Destination, Entry, Palette, Shell};
use crate::{
    accounts::Provider,
    models::{Catalog, Model},
};
use globe_engine::engine::cli::{Command, DelegationRequest, Isolation, Mode, Reply, Target};
use gpui::{AppContext, Context, Entity, Window};
use std::rc::Rc;

pub(super) struct Choice {
    model: Model,
    isolation: Isolation,
    text: Rc<str>,
}

impl Shell {
    pub(in crate::shell) fn choose_delegate(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.overlaid()
            || self.panel.is_some()
            || self.question.is_some()
            || self.stash.is_some()
        {
            return;
        }
        let Some(chat) = self.chat_in_front(window, cx) else {
            return;
        };
        if self.delegating.contains(&chat.entity_id()) {
            return;
        }
        let Some(text) = chat.read(cx).delegation_text(cx) else {
            chat.update(cx, |chat, cx| {
                chat.stash_note(
                    "Write a text task in an existing conversation outside plan mode.",
                    cx,
                )
            });
            return;
        };
        let text: Rc<str> = Rc::from(text);
        let current = chat.read(cx).model(cx);
        let catalog = cx.global::<Catalog>();
        let mut choices = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut offer = |model: Model| {
            if !seen.insert(model.clone()) {
                return;
            }
            let name = catalog.name(&model);
            let mode = if model.provider == Provider::Acp {
                "Agent permissions"
            } else {
                "Supervised"
            };
            for (isolation, location) in [
                (Isolation::Shared, "Share this checkout"),
                (Isolation::Worktree, "New Git worktree"),
            ] {
                let entry = Entry {
                    title: name.clone(),
                    detail: format!("{location} · {mode}"),
                };
                let choice = Choice {
                    model: model.clone(),
                    isolation,
                    text: text.clone(),
                };
                choices.push((entry, Destination::StartTask(Box::new(choice))));
            }
        };
        offer(current);
        for group in catalog.groups() {
            for item in group.entries.iter().filter(|item| !item.older) {
                offer(group.model(&item.id));
            }
        }
        let (items, actions) = choices.into_iter().unzip();
        let view = cx.new(|cx| {
            Palette::new(
                items,
                None,
                Some("Delegate this draft to a new agent"),
                window,
                cx,
            )
        });
        self.present_commands(chat, view, actions, window, cx);
    }

    pub(super) fn start_task(
        &mut self,
        chat: Entity<Chat>,
        choice: &Choice,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.chat_in_front(window, cx).as_ref() != Some(&chat)
            || chat.read(cx).delegation_text(cx).as_deref() != Some(choice.text.as_ref())
        {
            return;
        }
        let Some((data, build)) = self.host.share_address() else {
            chat.update(cx, |chat, cx| {
                chat.stash_note("Wait for the local agent host to reconnect.", cx)
            });
            return;
        };
        if !self.delegating.insert(chat.entity_id()) {
            return;
        }
        let model = &choice.model;
        let driver = match model.provider {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Acp => "acp",
        };
        let original = choice.text.clone();
        let command = Command::Delegate {
            parent: chat.read(cx).id().to_owned(),
            request: Box::new(DelegationRequest {
                client_request_id: None,
                task: original.to_string(),
                title: None,
                isolation: choice.isolation,
                mode: Mode::Async,
                timeout_ms: None,
                target: Some(Target {
                    driver_kind: Some(driver.into()),
                    model: model.id.clone(),
                    provider_instance_id: model.backend.clone(),
                    effort: None,
                }),
            }),
        };
        let launch = cx.background_spawn(async move {
            let socket = globe_host::connect(&data).map_err(|e| e.to_string())?;
            command.request(socket, build)
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = launch.await;
            let _ = this.update_in(cx, |shell, window, cx| {
                shell.delegating.remove(&chat.entity_id());
                if !shell
                    .spaces
                    .iter()
                    .any(|space| space.threads.contains(&chat))
                {
                    return;
                }
                chat.update(cx, |chat, cx| match result {
                    Ok(Reply::Changed(_)) => {
                        if chat.delegation_text(cx).as_deref() == Some(original.as_ref()) {
                            chat.replace_stash_draft(Default::default(), window, cx);
                        }
                        chat.stash_note(
                            "Delegated. Open the child thread to follow its progress.",
                            cx,
                        );
                    }
                    Err(reason) => chat.stash_note(reason, cx),
                    _ => chat.stash_note("Check the thread list before trying again.", cx),
                });
            });
        })
        .detach();
    }
}
