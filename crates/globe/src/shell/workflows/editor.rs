use super::*;
use gpui_component::input::{
    IndentInline, Input, InputState, OutdentInline, Textarea, TextareaState,
};
use uuid::Uuid;

pub(super) const EXAMPLE: &str = r#"{
  "name": "review",
  "version": 1,
  "steps": [
    {"kind":"step","name":"notes","value":"Changes ready for review"},
    {"kind":"ask","name":"approve","title":"{{steps.notes}}. Continue?","choices":["Approve","Hold"]},
    {"kind":"stop","name":"held","unless":{"step":"approve","equals":"Approve"},"reason":"Held for review"},
    {"kind":"step","name":"result","value":"Review approved"}
  ]
}"#;

pub(super) enum Editor {
    Store {
        key: Entity<InputState>,
        data: Entity<TextareaState>,
        revision: u64,
        editing: bool,
    },
    Define(Entity<TextareaState>),
    Hook {
        workflow: String,
        version: u32,
        project: String,
        name: Entity<InputState>,
        triggers: Vec<String>,
    },
    Start {
        name: String,
        version: u32,
        project: Option<String>,
        input: Entity<TextareaState>,
        key: Entity<InputState>,
        subject: Entity<InputState>,
        timing: Option<timers::Timing>,
    },
    Decide {
        run: String,
        revision: u64,
        decision: Decision,
        reason: Entity<InputState>,
    },
    Signal {
        run: String,
        revision: u64,
        name: String,
        data: Entity<TextareaState>,
    },
}

#[derive(Clone)]
pub(super) enum Decision {
    Answer {
        name: String,
        choice: String,
        required: bool,
    },
    Withdraw {
        name: String,
    },
    Cancel,
}

impl Shell {
    pub(super) fn edit_workflow_store(
        &mut self,
        name: Option<&str>,
        revision: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(snapshot) = self
            .workflows
            .snapshot
            .as_ref()
            .filter(|s| s.store_revision == revision)
        else {
            return;
        };
        let initial = match name {
            Some(key) => {
                let Some(stored) = snapshot.entries.iter().find(|entry| entry.key == key) else {
                    return;
                };
                serde_json::to_string_pretty(&stored.value).unwrap_or_default()
            }
            None => String::new(),
        };
        let key = cx.new(|cx| {
            let mut field = InputState::new(window, cx).placeholder("Store key");
            if let Some(name) = name {
                field.set_value(name.to_owned(), window, cx);
            }
            field
        });
        let data = cx.new(|cx| {
            let mut area = TextareaState::new(window, cx)
                .auto_grow(3, 12)
                .placeholder("JSON value");
            area.set_value(initial, window, cx);
            area
        });
        if name.is_some() {
            data.focus_handle(cx).focus(window, cx);
        } else {
            key.focus_handle(cx).focus(window, cx);
        }
        self.workflow_edit(
            Editor::Store {
                key,
                data,
                revision,
                editing: name.is_some(),
            },
            cx,
        );
    }

    fn workflow_edit(&mut self, editor: Editor, cx: &mut Context<Self>) {
        if self.workflows.writing {
            return;
        }
        self.workflows.request = None;
        self.workflows.refresh = None;
        self.workflows.error = None;
        self.workflows.editor = Some(editor);
        self.page_scroll.set_offset(Point::default());
        cx.notify();
    }

    pub(super) fn edit_definition(
        &mut self,
        source: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let field = cx.new(|cx| {
            let mut area = TextareaState::new(window, cx)
                .auto_grow(7, 15)
                .placeholder("Native JSON or T3 workflow source");
            area.set_value(source, window, cx);
            area
        });
        field.focus_handle(cx).focus(window, cx);
        self.workflow_edit(Editor::Define(field), cx);
    }

    pub(super) fn edit_hook(
        &mut self,
        workflow: String,
        version: u32,
        project: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(definition) = self
            .workflows
            .snapshot
            .as_ref()
            .and_then(|snapshot| snapshot.definition.as_ref())
            .filter(|definition| definition.name == workflow && definition.version == version)
        else {
            return;
        };
        let triggers = definition.tracker_triggers();
        let name = cx.new(|cx| {
            let mut field = InputState::new(window, cx).placeholder("Trigger name");
            field.set_value(
                triggers.first().cloned().unwrap_or_else(|| "events".into()),
                window,
                cx,
            );
            field
        });
        name.focus_handle(cx).focus(window, cx);
        self.workflow_edit(
            Editor::Hook {
                workflow,
                version,
                project,
                name,
                triggers,
            },
            cx,
        );
    }

    pub(super) fn start_form(
        &mut self,
        definition: Definition,
        scheduled: bool,
        has_agents: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = has_agents.then(|| space_id(&self.spaces[self.active].project.root));
        let input = cx.new(|cx| {
            let mut area = TextareaState::new(window, cx)
                .auto_grow(2, 10)
                .placeholder("Run input as JSON");
            area.set_value("{}", window, cx);
            area
        });
        let subject =
            cx.new(|cx| InputState::new(window, cx).placeholder("URL or item ID (optional)"));
        let key = cx.new(|cx| {
            let mut field = InputState::new(window, cx).placeholder("A unique run key");
            field.set_value(Uuid::new_v4().to_string(), window, cx);
            field
        });
        input.focus_handle(cx).focus(window, cx);
        let name = definition.name.clone();
        let version = definition.version;
        let timing = scheduled
            .then(|| timers::Timing::new(definition, self.workflows.zone.as_ref(), window, cx));
        self.workflow_edit(
            Editor::Start {
                name,
                version,
                project,
                input,
                key,
                subject,
                timing,
            },
            cx,
        );
    }

    pub(super) fn workflow_decision(
        &mut self,
        run: String,
        revision: u64,
        decision: Decision,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let reason = cx.new(|cx| InputState::new(window, cx).placeholder("Add an explanation"));
        reason.focus_handle(cx).focus(window, cx);
        self.workflow_edit(
            Editor::Decide {
                run,
                revision,
                decision,
                reason,
            },
            cx,
        );
    }

    pub(super) fn workflow_signal(
        &mut self,
        run: String,
        revision: u64,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let data = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("Signal JSON")
        });
        data.focus_handle(cx).focus(window, cx);
        self.workflow_edit(
            Editor::Signal {
                run,
                revision,
                name,
                data,
            },
            cx,
        );
    }
}

fn field_json(data: &Entity<TextareaState>, cx: &App) -> Result<serde_json::Value, String> {
    let source = data.read(cx).value();
    if source.len() > globe_engine::engine::cli::workflows::SOURCE_LIMIT {
        return Err("Use up to 64 KiB of JSON.".into());
    }
    serde_json::from_str(&source).map_err(|e| format!("Invalid JSON. {e}"))
}

impl Editor {
    fn request(&self, state: &Workflows, cx: &App) -> Result<Request, String> {
        Ok(match self {
            Self::Store {
                key,
                data,
                revision,
                editing,
            } => {
                let key = key.read(cx).value().to_string();
                if !*editing
                    && state.snapshot.as_ref().is_some_and(|snapshot| {
                        snapshot.entries.iter().any(|entry| entry.key == key)
                    })
                {
                    return Err("That key already exists. Go back and edit its value.".into());
                }
                Request::Put {
                    key,
                    value: field_json(data, cx)?,
                    revision: Some(*revision),
                }
            }
            Self::Signal {
                run,
                revision,
                name,
                data,
            } => Request::Change {
                run_id: run.clone(),
                revision: *revision,
                change: Change::Deliver {
                    name: name.clone(),
                    value: field_json(data, cx)?,
                },
            },
            Self::Hook {
                workflow,
                version,
                project,
                name,
                ..
            } => Request::CreateHook {
                workflow: workflow.clone(),
                version: Some(*version),
                project: project.clone(),
                name: name.read(cx).value().trim().to_owned(),
            },
            Self::Define(source) => {
                let source = source.read(cx).value().to_string();
                Definition::parse(&source)?;
                Request::Define { source }
            }
            Self::Start {
                name,
                version,
                project,
                input,
                key,
                subject,
                timing,
            } => {
                let key = key.read(cx).value().trim().to_owned();
                if key.is_empty() {
                    return Err("Enter a key so a retry finds the same run.".into());
                }
                let subject = subject.read(cx).value().trim().to_owned();
                let subject = (!subject.is_empty()).then_some(subject);
                if let Some(timing) = timing {
                    return Ok(Request::Schedule(ScheduleRequest {
                        id: key,
                        workflow: name.clone(),
                        version: Some(*version),
                        reviewed_source: Some(timing.reviewed.source()?),
                        project: project.clone(),
                        input: field_json(input, cx)?,
                        subject,
                        schedule: timing.schedule(cx)?,
                    }));
                }
                Request::Start {
                    workflow: name.clone(),
                    version: Some(*version),
                    project: project.clone(),
                    key: Some(key),
                    input: field_json(input, cx)?,
                    subject,
                }
            }
            Self::Decide {
                run,
                revision,
                decision,
                reason,
            } => {
                let reason = reason.read(cx).value().trim().to_owned();
                let reason = (!reason.is_empty()).then_some(reason);
                let change = match decision {
                    Decision::Answer {
                        name,
                        choice,
                        required,
                    } => {
                        if *required && reason.is_none() {
                            return Err("This answer needs an explanation.".into());
                        }
                        Change::Signal {
                            name: name.clone(),
                            choice: choice.clone(),
                            reason,
                        }
                    }
                    Decision::Withdraw { name } => Change::Withdraw {
                        name: name.clone(),
                        reason,
                    },
                    Decision::Cancel => Change::Cancel { reason },
                };
                Request::Change {
                    run_id: run.clone(),
                    revision: *revision,
                    change,
                }
            }
        })
    }

    pub(super) fn view(&self, shell: &Shell, cx: &Context<Shell>) -> Div {
        let busy = shell.workflows.writing;
        let (title, save, target, fields) = match self {
            Self::Store {
                key, data, editing, ..
            } => (
                if *editing {
                    "Edit shared value"
                } else {
                    "Add shared value"
                }
                .to_owned(),
                "Save value",
                data.entity_id(),
                column()
                    .child(hint("Key"))
                    .child(
                        Input::new(key)
                            .aria_label("Store key")
                            .disabled(busy || *editing)
                            .w_full(),
                    )
                    .child(hint("JSON value"))
                    .child(
                        Textarea::new(data)
                            .aria_label("JSON value")
                            .disabled(busy)
                            .w_full(),
                    )
                    .child(hint(
                        "All local workflows can use this value. Keep secrets out of the store.",
                    )),
            ),
            Self::Signal { name, data, .. } => (
                format!("Send data to {name}"),
                "Send signal",
                data.entity_id(),
                column()
                    .child(hint(
                        "This JSON becomes the step output. Sending it continues the run.",
                    ))
                    .child(
                        Textarea::new(data)
                            .aria_label("Signal JSON")
                            .disabled(busy)
                            .w_full(),
                    ),
            ),
            Self::Hook { workflow, version, project, name, triggers } if !triggers.is_empty() => (
                format!("Tracker trigger for {workflow} · v{version}"),
                "Enable trigger",
                name.entity_id(),
                column()
                    .child(hint(format!("Project · {}", shell.workflow_project(project))))
                    .child(hint(format!("Choose a declared trigger · {}", triggers.join(", "))))
                    .child(Input::new(name).aria_label("Tracker trigger name").disabled(busy).w_full())
                    .child(hint("Globe will check this project’s tracker for new items while the host is running. This does not open a public URL."))
                    .child(hint("Tracker text comes from other people. Review the workflow before enabling it. Agent steps can incur charges.")),
            ),
            Self::Hook { workflow, version, project, name, .. } => (
                format!("Webhook for {workflow} · v{version}"),
                "Create webhook",
                name.entity_id(),
                column()
                    .child(hint(format!("Project · {}",shell.workflow_project(project))))
                    .child(Input::new(name).aria_label("Webhook name").disabled(busy).w_full())
                    .child(hint("Anyone with the secret path can start this version while the project is shared with agent turns enabled. Agent steps can incur charges."))
                    .child(hint("Treat event data as untrusted. The definition can read {{input.body}}, {{input.method}}, {{input.query}} and selected delivery headers."))
                    .child(hint("Creating a webhook does not start a run or change sharing settings.")),
            ),
            Self::Define(source) => {
                let fields = column()
                    .child(hint("Give each version a new number. Existing runs keep their original steps."))
                    .child(Textarea::new(source).aria_label("Workflow source").disabled(busy).w_full())
                    .child(hint("Paste a self-contained T3 workflow or native JSON. To use local imports, load the workflow from a file. Globe never runs arbitrary scripts."))
                    .child(hint("In JSON, use {{input.key}} and {{steps.name}} for inputs and previous results. An ask step accepts choices. A stop step can use when or unless."))
                    .child(hint(r#"To receive JSON here or from the CLI, add {"kind":"wait","name":"ci","channel":"build"}. Read fields with {{steps.ci.status}}."#))
                    .child(hint(r#"For a supervised agent, add {"kind":"agent","name":"review","provider":"codex","brief":"Review {{steps.notes}}"}."#))
                    .child(hint(r#"For typed replies, add "returns":{"count":"integer"} and ask for exactly that JSON object. Read it with {{steps.review.count}}."#))
                    .child(hint(r#"To call a saved workflow, add {"kind":"invoke","name":"check","workflow":"review","version":1}. Use {{steps.check.outcome}} and {{steps.check.value}} for its result."#))
                    .child(hint("Saving only registers this definition. Review every step before you start a run."));
                (
                    "Workflow definition".to_owned(),
                    "Save definition",
                    source.entity_id(),
                    fields,
                )
            }
            Self::Start {
                name,
                version,
                project,
                input,
                key,
                subject,
                timing,
            } => {
                let fields = column()
                    .when_some(project.as_deref(), |d,id| d.child(hint(format!(
                        "Agents run in {} with Supervised permissions. Usage may count toward your provider limits.",
                        shell.workflow_project(id)
                    ))))
                    .when_some(timing.as_ref(), |d, form| d.child(form.view(busy, cx)))
                    .child(hint("Input JSON"))
                    .child(Textarea::new(input).aria_label("Run input").disabled(busy).w_full())
                    .child(hint("Subject"))
                    .child(Input::new(subject).aria_label("Subject").disabled(busy).w_full());
                if timing.is_some() {
                    (
                        format!("Schedule {name} · v{version}"),
                        "Create schedule",
                        input.entity_id(),
                        fields.child(hint("Globe adds {{input.scheduledAt}} to the input object for each run. This schedule uses the version shown above, even when you save a newer one.")),
                    )
                } else {
                    (
                        format!("Start {name} · v{version}"),
                        "Start run",
                        input.entity_id(),
                        fields
                            .child(hint(
                                "Run key · Reuse this key to find the same run after a retry.",
                            ))
                            .child(
                                Input::new(key)
                                    .aria_label("Run key")
                                    .disabled(busy)
                                    .w_full(),
                            ),
                    )
                }
            }
            Self::Decide {
                run,
                revision,
                decision,
                reason,
            } => {
                let detail = shell
                    .workflows
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.detail.as_ref())
                    .filter(|detail| detail.run.run_id == *run && detail.run.revision == *revision);
                let (title, save, prompt) = match decision {
                    Decision::Answer {
                        name,
                        choice,
                        required,
                    } => (
                        format!("{name} · {choice}"),
                        "Submit answer",
                        if *required {
                            "Explain your decision."
                        } else {
                            "Explanation (optional)"
                        },
                    ),
                    Decision::Withdraw { name } => (
                        format!("Withdraw {name}?"),
                        "Withdraw",
                        "T3 workflows receive no answer and may continue. Native JSON workflows stop. You can add a reason.",
                    ),
                    Decision::Cancel => (
                        "Cancel this run?".into(),
                        "Cancel run",
                        "Globe will stop this run's active turn and skip all remaining steps. You can add a reason.",
                    ),
                };
                (
                    title,
                    save,
                    reason.entity_id(),
                    column()
                        .when_some(detail, |d, detail| {
                            d.child(hint(format!(
                                "{} · v{}",
                                detail.run.title, detail.run.version
                            )))
                            .when_some(
                                detail.questions.first(),
                                |d, question| {
                                    d.child(view::body(
                                        "workflow-confirm-question".into(),
                                        question.request.title.clone(),
                                    ))
                                },
                            )
                        })
                        .child(hint(prompt))
                        .child(
                            Input::new(reason)
                                .aria_label("Reason")
                                .disabled(busy)
                                .w_full(),
                        ),
                )
            }
        };
        column()
            .gap(px(14.))
            .capture_action(cx.listener(|_, _: &IndentInline, w, cx| {
                cx.stop_propagation();
                w.focus_next(cx);
            }))
            .capture_action(cx.listener(|_, _: &OutdentInline, w, cx| {
                cx.stop_propagation();
                w.focus_prev(cx);
            }))
            .child(heading(title))
            .child(fields)
            .when_some(shell.workflows.error.as_ref(), |d, error| {
                d.child(hint(error.clone()).text_color(ui::DANGER))
            })
            .child(
                row()
                    .justify_end()
                    .child(
                        button("workflow-discard", "Back")
                            .quiet()
                            .when(busy, |b| b.off("Waiting for the host…"))
                            .acts_on(target)
                            .on_click(cx.listener(|shell, _, w, cx| {
                                shell.workflows.editor = None;
                                shell.workflows.error = None;
                                shell.page_scroll.set_offset(Point::default());
                                w.focus(&shell.focus, cx);
                                shell.refresh_workflows_later(cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        button("workflow-save", save)
                            .main()
                            .when(busy, |b| b.off("Waiting for the host…"))
                            .acts_on(target)
                            .on_click(cx.listener(|shell, _, _, cx| {
                                let Some(editor) = &shell.workflows.editor else {
                                    return;
                                };
                                match editor.request(&shell.workflows, cx) {
                                    Ok(action) => shell.workflow_request(action, cx),
                                    Err(error) => {
                                        shell.workflows.error = Some(error);
                                        cx.notify();
                                    }
                                }
                            })),
                    ),
            )
    }
}
