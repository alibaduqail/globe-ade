use super::*;
use globe_core::policy::{self, Capability};
use globe_engine::engine::cli::workflows::{Hook, HookChange};

impl Shell {
    pub(super) fn hook_button(
        &self,
        def: &Definition,
        enabled: bool,
        cx: &Context<Self>,
    ) -> ui::Button {
        let root = self.spaces[self.active].project.root.clone();
        button(
            "workflow-hook",
            if def.tracker_triggers().is_empty() {
                "Webhook…"
            } else {
                "Tracker trigger…"
            },
        )
        .small()
        .when(self.placeholder, |b| b.off("Open a local project first."))
        .when(!enabled || self.workflows.writing, |b| {
            b.off("Enable workflows to add a trigger.")
        })
        .when(!policy::current().allows(Capability::WebhookTasks), |b| {
            b.off("Workflow triggers are disabled on this computer.")
        })
        .acts_on(((def.name.clone(), Serial(def.version as usize)), root))
        .on_click(cx.listener(
            |s, ((name, version), root): &((String, Serial), std::path::PathBuf), window, cx| {
                s.edit_hook(name.clone(), version.0 as u32, space_id(root), window, cx);
            },
        ))
    }

    pub(super) fn workflow_hooks(&self, snapshot: &Snapshot, cx: &Context<Self>) -> Div {
        if snapshot.hooks.is_empty() {
            return view::card()
                .debug_selector(|| "workflow-hooks-empty".into())
                .child(heading("No triggers"))
                .child(hint(
                    "Open a definition and choose Tracker trigger or Webhook to receive events for this project.",
                ));
        }
        column()
            .when(snapshot.hooks.iter().any(|h| h.opened.is_none()), |d| d.child(hint("Add a webhook’s secret path to the project’s sharing URL. Anyone with the full URL can start that version while the host allows agent turns. Use HTTPS outside this Mac.")))
            .children(snapshot.hooks.iter().enumerate().map(|(i,h)|self.hook_card(i,h,snapshot.enabled,cx)))
    }

    fn hook_card(&self, i: usize, h: &Hook, enabled: bool, cx: &Context<Self>) -> Div {
        let busy = self.workflows.writing;
        let allowed = policy::current().allows(Capability::WebhookTasks);
        let selected = (h.id.clone(), Serial(h.revision as usize));
        let (verb, label, toggle) = if h.paused {
            ("resume", "Resume", HookChange::Resume)
        } else {
            ("pause", "Pause", HookChange::Pause)
        };
        let change = h.change(toggle);
        let webhook = h.opened.is_none();
        let copied = webhook && self.workflows.copied.as_ref() == Some(&h.id);
        let mut actions = row()
            .when(webhook, |row| {
                row.child(
                    button(
                        format!("hook-copy-{i}"),
                        if copied {
                            "Path copied"
                        } else {
                            "Copy secret path"
                        },
                    )
                    .small()
                    .when(!allowed || busy, |b| b.off("The path is unavailable."))
                    .acts_on(selected.clone())
                    .on_click(cx.listener(
                        |s, (id, _): &(String, Serial), _, cx| {
                            s.workflow_request(
                                Request::Hooks {
                                    id: Some(id.clone()),
                                },
                                cx,
                            );
                        },
                    )),
                )
            })
            .child(
                button(format!("hook-{verb}-{i}"), label)
                    .small()
                    .when(busy, |b| b.off("Waiting for the host…"))
                    .when(h.paused && !(enabled && allowed), |b| {
                        b.off("Enable workflows and triggers before resuming.")
                    })
                    .acts_on(selected.clone())
                    .on_click(
                        cx.listener(move |s, _, _, cx| s.workflow_request(change.clone(), cx)),
                    ),
            );
        for (verb, label) in [("rotate", "Rotate path"), ("remove", "Remove")] {
            if !webhook && verb == "rotate" {
                continue;
            }
            actions = actions.child(
                button(format!("hook-{verb}-{i}"), label)
                    .small()
                    .quiet()
                    .when(busy || (verb == "rotate" && !allowed), |b| {
                        b.off("Unavailable")
                    })
                    .acts_on((verb, selected.clone()))
                    .on_click(cx.listener(
                        |s, (action, (id, v)): &(&str, (String, Serial)), _, cx| {
                            s.workflows.remove = Some(format!("{action}:{id}:{}", v.0));
                            cx.notify();
                        },
                    )),
            );
        }
        let status = if !allowed || !enabled {
            "Disabled"
        } else if h.paused {
            "Paused"
        } else {
            "Active"
        };
        let mut card = view::card()
            .child(
                row()
                    .justify_between()
                    .child(heading(format!(
                        "{} · {} v{}",
                        h.name, h.workflow, h.version
                    )))
                    .child(hint(status)),
            )
            .child(hint(self.workflow_project(&h.project)))
            .when_some(h.opened.as_deref(), |card, kind| {
                let event = if kind == "issues" {
                    "Issue opened"
                } else {
                    "Pull request opened"
                };
                let tracker = h
                    .tracker
                    .as_deref()
                    .unwrap_or("Waiting for the first check");
                card.child(hint(format!("{event} · {tracker}")))
            })
            .when_some(h.error.as_ref(), |card, error| {
                card.child(hint(error.clone()).text_color(ui::WARNING))
            })
            .child(actions)
            .when(copied, |d| {
                d.child(
                    hint("Keep the path private.")
                        .debug_selector(move || format!("hook-copied-{i}")),
                )
            });
        for (verb, message, label, change) in [
            (
                "rotate",
                "The old path will immediately stop accepting events. Update your sender with the new path.",
                "Rotate path",
                HookChange::Rotate,
            ),
            (
                "remove",
                "Remove this trigger? Runs already started will continue.",
                "Remove trigger",
                HookChange::Remove,
            ),
        ] {
            if !webhook && verb == "rotate" {
                continue;
            }
            if self.workflows.remove == Some(format!("{verb}:{}:{}", h.id, h.revision)) {
                let action = h.change(change);
                card = card.child(hint(message)).child(
                    row().child(self.keep_workflow(cx)).child(
                        button(format!("hook-{verb}-confirm"), label)
                            .small()
                            .danger()
                            .acts_on((verb, selected.clone()))
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.workflow_request(action.clone(), cx)
                            })),
                    ),
                );
            }
        }
        card
    }
}
