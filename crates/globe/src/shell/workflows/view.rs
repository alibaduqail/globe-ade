use super::*;
use editor::{Decision, EXAMPLE};
use globe_engine::engine::cli::workflows::{Choice, Detail, Question, Run, Status, StepStatus};

fn needs_input(run: &Run) -> bool {
    run.status == Status::Paused
        || (run.status == Status::Waiting
            && run
                .progress
                .step
                .as_ref()
                .is_some_and(|step| !matches!(step.kind.as_str(), "sleep" | "invoke" | "queue")))
}

pub(super) fn card() -> Div {
    column().rounded(px(12.)).p(px(14.)).bg(ui::RAISED)
}

fn emphasis(status: Status) -> ui::Shade {
    match status {
        Status::Completed => ui::GOOD,
        Status::Waiting | Status::Paused => ui::WARNING,
        Status::Cancelled | Status::Stopped | Status::Skipped => ui::MUTED,
        Status::Running => ui::STRONG,
    }
}

pub(super) fn body(id: String, text: String) -> impl IntoElement {
    div()
        .id(id)
        .w_full()
        .max_h(px(240.))
        .overflow_y_scroll()
        .p(px(10.))
        .rounded(px(8.))
        .bg(ui::SUNKEN)
        .text_size(px(13.))
        .line_height(px(20.))
        .child(text)
}

fn time(text: &str, state: &Workflows) -> String {
    let (Ok(timestamp), Some(zone)) = (text.parse::<jiff::Timestamp>(), state.zone.as_ref()) else {
        return text.into();
    };
    timestamp
        .to_zoned(zone.clone())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

impl Shell {
    pub(in crate::shell) fn workflow_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.workflows;
        if let Some(editor) = &state.editor {
            return editor.view(self, cx);
        }
        let mut view = column().gap(px(14.));
        if let Some(error) = &state.error {
            view = view.child(hint(error.clone()).text_color(ui::DANGER));
        }
        let refresh = button("workflow-refresh", "Refresh")
            .small()
            .when(state.request.is_some(), |b| b.off("Refreshing…"))
            .acts_on(Fixed)
            .on_click(cx.listener(|s, _, _, cx| s.open_workflows(cx)));
        let Some(snapshot) = state.snapshot.as_ref() else {
            return view.child(row().child(refresh).when(state.error.is_none(), |d| {
                d.child(hint("Loading workflows…"))
            }));
        };
        let detailed = state.store || snapshot.detail.is_some() || snapshot.definition.is_some();
        if detailed {
            view = view.child(
                row()
                    .justify_between()
                    .child(
                        button("workflow-back", "Back to workflows")
                            .quiet()
                            .small()
                            .when(state.writing, |b| b.off("Waiting for the host…"))
                            .acts_on(Fixed)
                            .on_click(
                                cx.listener(|s, _, _, cx| s.workflow_request(Request::List, cx)),
                            ),
                    )
                    .child(refresh),
            );
        } else {
            view = view.child(
                row()
                    .justify_between()
                    .child(
                        button("workflow-new", "New workflow")
                            .main()
                            .when(state.writing, |b| b.off("Waiting for the host…"))
                            .acts_on(Fixed)
                            .on_click(
                                cx.listener(|s, _, w, cx| s.edit_definition(EXAMPLE.into(), w, cx)),
                            ),
                    )
                    .child(
                        row()
                            .child(
                                button(
                                    "workflow-store",
                                    format!("Shared store · {}", snapshot.store_size),
                                )
                                .small()
                                .when(state.writing, |b| b.off("Waiting for the host…"))
                                .acts_on(Fixed)
                                .on_click(cx.listener(
                                    |s, _, _, cx| {
                                        s.workflow_request(
                                            Request::Store {
                                                prefix: String::new(),
                                            },
                                            cx,
                                        )
                                    },
                                )),
                            )
                            .child(refresh)
                            .child(
                                button(
                                    "workflow-enable",
                                    if snapshot.enabled {
                                        "Disable workflows"
                                    } else {
                                        "Enable workflows"
                                    },
                                )
                                .small()
                                .quiet()
                                .when(state.writing, |b| b.off("Waiting for the host…"))
                                .acts_on(if snapshot.enabled {
                                    "disable"
                                } else {
                                    "enable"
                                })
                                .on_click(cx.listener(
                                    |s, action: &&str, _, cx| {
                                        s.workflow_request(Request::Enable(*action == "enable"), cx)
                                    },
                                )),
                            ),
                    ),
            );
        }
        if !snapshot.enabled {
            view = view.child(hint("Workflows are disabled. Runs will continue when you enable them. Active agent turns can still finish.").text_color(ui::WARNING));
        }
        if state.store {
            return view.child(self.workflow_store_view(snapshot, cx));
        }
        if let Some(definition) = &snapshot.definition {
            return view.child(self.definition_card(definition, snapshot, cx));
        }
        if let Some(detail) = &snapshot.detail {
            return view.child(self.workflow_detail(detail, snapshot.enabled, cx));
        }
        if snapshot.workflows.is_empty() && snapshot.runs.is_empty() {
            return view.child(card().debug_selector(|| "workflow-empty".into()).child(heading("No workflows yet"))
                .child(hint("Chain supervised agents and pause for decisions. Start with an editable example that asks a question without calling an agent.")));
        }
        let count = snapshot.runs.iter().filter(|run| needs_input(run)).count();
        let tabs = [
            (Tab::Needs, "Needs you", count),
            (Tab::Runs, "All runs", snapshot.runs.len()),
            (Tab::Definitions, "Definitions", snapshot.workflows.len()),
            (Tab::Schedules, "Schedules", snapshot.timers.len()),
            (Tab::Hooks, "Webhooks", snapshot.hooks.len()),
        ];
        let tab = state.tab.unwrap_or({
            if count > 0 {
                Tab::Needs
            } else if snapshot.runs.is_empty() {
                Tab::Definitions
            } else {
                Tab::Runs
            }
        });
        view = view.child(
            row().children(tabs.into_iter().map(|(target, label, count)| {
                button(
                    format!("workflow-tab-{label}"),
                    format!("{label} · {count}"),
                )
                .small()
                .selected(tab == target)
                .acts_on(label)
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.workflows.tab = Some(target);
                    s.workflows.remove = None;
                    s.page_scroll.set_offset(Point::default());
                    cx.notify();
                }))
            })),
        );
        if tab == Tab::Hooks {
            return view.child(self.workflow_hooks(snapshot, cx));
        }
        if tab == Tab::Schedules {
            return view.child(self.workflow_schedules(snapshot, cx));
        }
        if tab == Tab::Definitions {
            return view
                .when(snapshot.workflows.is_empty(), |d| {
                    d.child(hint("Create a definition to start a run."))
                })
                .children(snapshot.workflows.iter().map(|def| {
                    let name = def.name.clone();
                    let version = def.version;
                    card()
                        .child(
                            row()
                                .justify_between()
                                .child(heading(format!("{name} · v{version}")))
                                .child(
                                    button(
                                        format!("workflow-review-{name}-{version}"),
                                        "Review & run",
                                    )
                                    .small()
                                    .acts_on((name, Serial(version as usize)))
                                    .on_click(cx.listener(
                                        |s, (name, v): &(String, Serial), _, cx| {
                                            s.workflow_request(
                                                Request::Get {
                                                    name: name.clone(),
                                                    version: Some(v.0 as u32),
                                                },
                                                cx,
                                            )
                                        },
                                    )),
                                ),
                        )
                        .child(hint(format!(
                            "{} steps · {} agent calls{}",
                            def.steps,
                            def.agents,
                            tags(&def.tags)
                        )))
                }));
        }
        view.when(tab == Tab::Needs && count == 0, |d| {
            d.child(hint("No runs need your input."))
        })
        .when(tab == Tab::Runs && snapshot.runs.is_empty(), |d| {
            d.child(hint("Pick a definition to start a run."))
        })
        .children(
            snapshot
                .runs
                .iter()
                .filter(|run| tab == Tab::Runs || needs_input(run))
                .enumerate()
                .map(|(index, run)| {
                    let progress = &run.progress;
                    let step = progress
                        .step
                        .as_ref()
                        .map(|s| format!(" · {}", s.name))
                        .unwrap_or_default();
                    let title = format!(
                        "{} · v{} · {} of {} steps{step}",
                        run.workflow, run.version, progress.done, progress.total
                    );
                    card()
                        .child(
                            row()
                                .justify_between()
                                .child(heading(run.title.clone()))
                                .child(hint(run.status.label()).text_color(emphasis(run.status))),
                        )
                        .child(hint(title))
                        .when_some(run.detail.as_ref(), |d, detail| {
                            d.child(hint(detail.chars().take(240).collect::<String>()))
                        })
                        .child(
                            row()
                                .justify_between()
                                .child(hint(time(&run.started_at, state)))
                                .child(
                                    button(
                                        format!("workflow-open-{index}"),
                                        if needs_input(run) {
                                            "Review run"
                                        } else {
                                            "Details"
                                        },
                                    )
                                    .small()
                                    .acts_on(run.run_id.clone())
                                    .on_click(cx.listener(
                                        |s, id: &String, _, cx| {
                                            s.workflow_request(
                                                Request::Show { run_id: id.clone() },
                                                cx,
                                            )
                                        },
                                    )),
                                ),
                        )
                }),
        )
    }

    fn definition_card(&self, def: &Definition, snapshot: &Snapshot, cx: &Context<Self>) -> Div {
        let has_agents = snapshot
            .workflows
            .iter()
            .any(|item| item.name == def.name && item.version == def.version && item.agents > 0);
        let busy = self.workflows.writing;
        let name = def.name.clone();
        let version = def.version;
        let id = format!("{name}@{version}");
        let selected = (name.clone(), Serial(version as usize));
        let latest = snapshot
            .workflows
            .iter()
            .filter(|item| item.name == name)
            .map(|item| item.version)
            .max()
            .unwrap_or(version);
        let source = def.source().unwrap_or_default();
        let next = def.source_for_version(latest.saturating_add(1));
        let start = |scheduled| {
            button(
                if scheduled {
                    "workflow-schedule"
                } else {
                    "workflow-start"
                },
                if scheduled { "Schedule…" } else { "Run…" },
            )
            .when(!scheduled, |b| b.main())
            .when(!snapshot.enabled || busy, |b| {
                b.off("Enable workflows before starting a run.")
            })
            .when(has_agents && self.placeholder, |b| {
                b.off("Open a local project for these agents.")
            })
            .acts_on((
                selected.clone(),
                self.spaces[self.active].project.root.clone(),
            ))
            .on_click(cx.listener(move |s, _, w, cx| {
                let def = s
                    .workflows
                    .snapshot
                    .as_ref()
                    .and_then(|snapshot| snapshot.definition.clone());
                if let Some(def) = def {
                    s.start_form(def, scheduled, has_agents, w, cx);
                }
            }))
        };
        let fork = button("workflow-version", "New version")
            .small()
            .when(busy, |b| b.off("Waiting for the host…"))
            .when(latest == u32::MAX, |b| {
                b.off("This workflow is at its maximum version.")
            })
            .acts_on(selected.clone())
            .on_click(cx.listener(move |s, _, w, cx| {
                if let Ok(source) = &next {
                    s.edit_definition(source.clone(), w, cx);
                }
            }));
        let delete = button("workflow-delete", "Delete")
            .small()
            .quiet()
            .when(busy, |b| b.off("Waiting for the host…"))
            .acts_on(id.clone())
            .on_click(cx.listener(|s, id: &String, _, cx| {
                s.workflows.remove = Some(id.clone());
                cx.notify();
            }));
        let advice = if has_agents {
            "Each agent step opens a new supervised thread in the selected project. Review the prompts first."
        } else {
            "This workflow runs locally without calling an agent."
        };
        let mut content = card()
            .child(heading(format!("{name} · v{version}{}", tags(&def.tags))))
            .child(hint(advice))
            .when(!def.declared_schedules().is_empty(), |d| {
                d.child(hint("Choose Schedule to review each declared time. Only the times you confirm will run."))
            })
            .child(body("workflow-source".into(), source))
            .children(snapshot.children.iter().enumerate().map(|(i, child)| {
                column()
                    .child(hint(format!(
                        "Child workflow · {} v{}",
                        child.name, child.version
                    )))
                    .child(body(
                        format!("workflow-child-source-{i}"),
                        child.source().unwrap_or_default(),
                    ))
            }))
            .child(
                row()
                    .child(start(false))
                    .child(start(true))
                    .child(self.hook_button(def, snapshot.enabled, cx))
                    .child(fork)
                    .child(delete),
            );
        if self.workflows.remove.as_ref() == Some(&id) {
            content = content
                .child(hint(
                    "Delete this version? Completed runs keep their history.",
                ))
                .child(
                    row().child(self.keep_workflow(cx)).child(
                        button("workflow-delete-confirm", "Delete version")
                            .small()
                            .danger()
                            .acts_on(selected)
                            .on_click(cx.listener(|s, (name, v): &(String, Serial), _, cx| {
                                s.workflow_request(
                                    Request::Delete {
                                        name: name.clone(),
                                        version: v.0 as u32,
                                    },
                                    cx,
                                );
                            })),
                    ),
                );
        }
        content
    }

    pub(super) fn keep_workflow(&self, cx: &Context<Self>) -> ui::Button {
        button("workflow-keep", "Keep")
            .small()
            .acts_on(Fixed)
            .on_click(cx.listener(|s, _, _, cx| {
                s.workflows.remove = None;
                s.refresh_workflows_later(cx);
                cx.notify();
            }))
    }

    fn workflow_detail(&self, detail: &Detail, enabled: bool, cx: &Context<Self>) -> Div {
        let run = &detail.run;
        let id = run.run_id.clone();
        let target = (id.clone(), Serial(run.revision as usize));
        let busy = self.workflows.writing;
        let mut view = column()
            .child(heading(format!("{} · v{}", run.title, run.version)))
            .child(
                hint(format!(
                    "{} · {} of {} steps · {}",
                    run.status.label(),
                    run.progress.done,
                    run.progress.total,
                    time(&run.started_at, &self.workflows)
                ))
                .text_color(emphasis(run.status)),
            )
            .child(hint(format!("{} · {id}{}", run.workflow, tags(&run.tags))))
            .when_some(run.project.as_deref(), |d, id| {
                d.child(hint(self.workflow_project(id)))
            })
            .when_some(run.subject.as_ref(), |d, subject| {
                d.child(hint(subject.clone()))
            })
            .when_some(detail.key.as_ref(), |d, key| {
                d.child(hint(format!("Key · {key}")))
            })
            .when_some(
                run.detail.as_ref().filter(|_| detail.questions.is_empty()),
                |d, why| d.child(hint(why.clone())),
            );
        for question in &detail.questions {
            view = view.child(self.workflow_question(question, run, enabled, cx));
        }
        let mut controls = row();
        if let Some(id) = &run.parent_run_id {
            controls = controls.child(self.related_workflow(
                "workflow-parent".into(),
                "Open parent",
                id,
                cx,
            ));
        }
        if run.status == Status::Waiting
            && let Some(step) = run.progress.step.as_ref().filter(|s| s.kind == "wait")
        {
            let name = step.name.clone();
            controls = controls.child(
                button("workflow-signal", "Send JSON…")
                    .main()
                    .when(!enabled || busy, |b| {
                        b.off("Enable workflows before sending.")
                    })
                    .acts_on(target.clone())
                    .on_click(cx.listener(move |s, (id, v): &(String, Serial), w, cx| {
                        s.workflow_signal(id.clone(), v.0 as u64, name.clone(), w, cx);
                    })),
            );
            let name = step.name.clone();
            controls = controls.child(
                button("workflow-withdraw", "Withdraw wait")
                    .small()
                    .when(!enabled || busy, |b| {
                        b.off("Enable workflows before withdrawing.")
                    })
                    .acts_on(target.clone())
                    .on_click(cx.listener(move |s, (id, v): &(String, Serial), w, cx| {
                        s.workflow_decision(
                            id.clone(),
                            v.0 as u64,
                            Decision::Withdraw { name: name.clone() },
                            w,
                            cx,
                        );
                    })),
            );
        }
        if run.status == Status::Paused {
            controls = controls.child(
                button(
                    "workflow-resume",
                    if run.uncertain {
                        "Recheck delivery"
                    } else {
                        "Retry step"
                    },
                )
                .main()
                .when(!enabled || busy, |b| {
                    b.off("Enable workflows before resuming.")
                })
                .acts_on(target.clone())
                .on_click(cx.listener(|s, (id, v): &(String, Serial), _, cx| {
                    s.workflow_request(
                        Request::Change {
                            run_id: id.clone(),
                            revision: v.0 as u64,
                            change: Change::Resume,
                        },
                        cx,
                    );
                })),
            );
        }
        if !run.status.ended() {
            controls = controls.child(
                button("workflow-cancel", "Cancel run")
                    .small()
                    .danger()
                    .when(busy || run.cancelling, |b| b.off("Waiting for the host…"))
                    .acts_on(target.clone())
                    .on_click(cx.listener(|s, (id, v): &(String, Serial), w, cx| {
                        s.workflow_decision(id.clone(), v.0 as u64, Decision::Cancel, w, cx)
                    })),
            );
        } else if self.workflows.remove.as_ref() == Some(&id) {
            controls = controls
                .child(hint(
                    "Remove this run and release its key? Agent threads stay.",
                ))
                .child(self.keep_workflow(cx))
                .child(
                    button("workflow-forget-confirm", "Remove run")
                        .small()
                        .danger()
                        .acts_on(target)
                        .on_click(cx.listener(|s, (id, v): &(String, Serial), _, cx| {
                            s.workflow_request(
                                Request::Change {
                                    run_id: id.clone(),
                                    revision: v.0 as u64,
                                    change: Change::Forget,
                                },
                                cx,
                            );
                        })),
                );
        } else {
            controls = controls.child(
                button("workflow-forget", "Remove from history")
                    .small()
                    .quiet()
                    .acts_on(id)
                    .on_click(cx.listener(|s, id: &String, _, cx| {
                        s.workflows.remove = Some(id.clone());
                        cx.notify();
                    })),
            );
        }
        view.child(controls)
            .when_some(run.result.as_ref(), |d, result| {
                d.child(heading("Result")).child(body(
                    "workflow-result".into(),
                    result
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| result.to_string()),
                ))
            })
            .child(heading("Steps"))
            .children(detail.steps.iter().map(|step| {
                let mut line = row()
                    .justify_between()
                    .child(heading(step.name.clone()))
                    .child(
                        hint(format!(
                            "{} · {:?} · attempt {}",
                            step.kind, step.status, step.attempts
                        ))
                        .when(step.status == StepStatus::Failed, |d| {
                            d.text_color(ui::DANGER)
                        }),
                    );
                if let Some(thread) = &step.thread_id {
                    line = line.child(self.workflow_thread(&step.name, thread, cx));
                }
                if let Some(child) = &step.child_run_id {
                    line = line.child(self.related_workflow(
                        format!("workflow-child-{}", step.name),
                        "Open child",
                        child,
                        cx,
                    ));
                }
                let mut section = card()
                    .child(line)
                    .when_some(step.detail.as_ref(), |d, text| d.child(hint(text.clone())));
                if let Some(value) = &step.result {
                    let text = value
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| value.to_string());
                    section = section.child(body(format!("workflow-output-{}", step.name), text));
                }
                for (index, failure) in step.failures.iter().enumerate() {
                    let mut previous =
                        row().child(hint(format!("Previous attempt · {}", failure.detail)));
                    if let Some(thread) = &failure.thread_id {
                        previous = previous.child(self.workflow_thread(
                            &format!("{}-{index}", step.name),
                            thread,
                            cx,
                        ));
                    }
                    section = section.child(previous);
                }
                section
            }))
    }

    fn related_workflow(
        &self,
        selector: String,
        label: &'static str,
        id: &str,
        cx: &Context<Self>,
    ) -> ui::Button {
        let exists = self
            .workflows
            .snapshot
            .as_ref()
            .is_some_and(|s| s.runs.iter().any(|r| r.run_id == id));
        button(selector, label)
            .small()
            .when(!exists, |b| b.off("This run was removed from history."))
            .when(self.workflows.writing, |b| b.off("Waiting for the host…"))
            .acts_on(id.to_owned())
            .on_click(cx.listener(|s, id: &String, _, cx| {
                s.workflow_request(Request::Show { run_id: id.clone() }, cx)
            }))
    }

    fn workflow_thread(&self, step: &str, id: &str, cx: &Context<Self>) -> ui::Button {
        button(format!("workflow-thread-{step}"), "Open thread")
            .small()
            .when(self.engine.thread(id).is_none(), |b| {
                b.off("Open the original project to see this thread.")
            })
            .acts_on(id.to_owned())
            .on_click(cx.listener(|s, id: &String, w, cx| {
                s.close_settings(w, cx);
                s.open_told(id.clone(), w, cx);
            }))
    }

    fn workflow_question(
        &self,
        question: &Question,
        run: &Run,
        enabled: bool,
        cx: &Context<Self>,
    ) -> Div {
        let target = (run.run_id.clone(), Serial(run.revision as usize));
        let busy = self.workflows.writing || !enabled;
        let name = question.name.clone();
        card()
            .child(heading(format!("{} · Needs you", question.name)))
            .when_some(question.request.kind_label.as_ref(), |d, label| {
                d.child(hint(label.clone()))
            })
            .child(body(
                "workflow-question".into(),
                question.request.title.clone(),
            ))
            .when_some(question.request.data.as_ref(), |d, data| {
                d.child(body("workflow-question-data".into(), data.to_string()))
            })
            .children(
                question
                    .request
                    .links
                    .iter()
                    .enumerate()
                    .filter_map(|(index, link)| {
                        let url = link.web_url()?.to_owned();
                        Some(
                            row().child(
                                button(
                                    format!("workflow-question-link-{index}"),
                                    link.label.clone(),
                                )
                                .small()
                                .quiet()
                                .tip(url.clone())
                                .acts_on(url)
                                .on_click(|url, _, cx| cx.open_url(url)),
                            ),
                        )
                    }),
            )
            .children(
                question
                    .request
                    .choices
                    .iter()
                    .enumerate()
                    .map(|(index, choice)| {
                        let answer = Decision::Answer {
                            name: question.name.clone(),
                            choice: choice.value().into(),
                            required: choice.requires_reason(),
                        };
                        let mut item = row().child(
                            button(
                                format!("workflow-answer-{index}"),
                                choice.value().to_owned(),
                            )
                            .small()
                            .when(busy, |b| b.off("Enable workflows before answering."))
                            .acts_on((target.clone(), choice.value().to_owned()))
                            .on_click(cx.listener(
                                move |s, ((id, v), _): &((String, Serial), String), w, cx| {
                                    s.workflow_decision(
                                        id.clone(),
                                        v.0 as u64,
                                        answer.clone(),
                                        w,
                                        cx,
                                    )
                                },
                            )),
                        );
                        if let Choice::Rich {
                            description: Some(description),
                            ..
                        } = choice
                        {
                            item = item.child(hint(description.clone()));
                        }
                        if choice.requires_reason() {
                            item = item.child(hint("Reason required"));
                        }
                        item
                    }),
            )
            .child(
                row().child(
                    button("workflow-withdraw", "Withdraw question")
                        .small()
                        .quiet()
                        .when(busy, |b| b.off("Enable workflows before withdrawing."))
                        .acts_on(target)
                        .on_click(cx.listener(move |s, (id, v): &(String, Serial), w, cx| {
                            s.workflow_decision(
                                id.clone(),
                                v.0 as u64,
                                Decision::Withdraw { name: name.clone() },
                                w,
                                cx,
                            )
                        })),
                ),
            )
    }
}

impl Shell {
    fn workflow_store_view(&self, snapshot: &Snapshot, cx: &Context<Self>) -> Div {
        let revision = Serial(snapshot.store_revision as usize);
        let state = &self.workflows;
        let add = button("workflow-store-new", "Add value")
            .main()
            .small()
            .when(state.writing, |b| b.off("Waiting for the host…"))
            .acts_on(revision)
            .on_click(
                cx.listener(|s, v: &Serial, w, cx| s.edit_workflow_store(None, v.0 as u64, w, cx)),
            );
        let entries = snapshot.entries.iter().enumerate().map(|(index, entry)| {
            let key = entry.key.clone();
            let target = (key.clone(), revision);
            let controls = if state.remove.as_deref() == Some(key.as_str()) {
                let confirm = button("workflow-store-confirm", "Delete key")
                    .danger()
                    .small()
                    .acts_on(target)
                    .on_click(cx.listener(|s, (key, v): &(String, Serial), _, cx| {
                        s.workflow_request(
                            Request::Remove {
                                key: key.clone(),
                                revision: Some(v.0 as u64),
                            },
                            cx,
                        );
                    }));
                row()
                    .child(hint("Remove this key for all workflows?"))
                    .child(self.keep_workflow(cx))
                    .child(confirm)
            } else {
                let edit = button(format!("workflow-store-edit-{index}"), "Edit")
                    .small()
                    .when(state.writing, |b| b.off("Waiting for the host…"))
                    .acts_on(target)
                    .on_click(cx.listener(|s, (key, v): &(String, Serial), w, cx| {
                        s.edit_workflow_store(Some(key), v.0 as u64, w, cx)
                    }));
                let delete = button(format!("workflow-store-delete-{index}"), "Delete")
                    .small()
                    .quiet()
                    .when(state.writing, |b| b.off("Waiting for the host…"))
                    .acts_on(key.clone())
                    .on_click(cx.listener(|s, key: &String, _, cx| {
                        s.workflows.remove = Some(key.clone());
                        cx.notify();
                    }));
                row().child(edit).child(delete)
            };
            card()
                .child(heading(key))
                .child(body(
                    format!("workflow-store-value-{index}"),
                    entry.value.to_string(),
                ))
                .child(controls)
        });
        let help = r#"Read a value with {"kind":"store","name":"target","key":"release"}. Add "from":"review" to save that step’s output instead."#;
        column()
            .child(row().justify_between().child(heading("Shared store")).child(add))
            .child(hint("All local workflows can read and write these values. Keep secrets out of the store."))
            .child(hint(help))
            .when(snapshot.entries.is_empty(), |d| d.child(hint("No shared values yet.").debug_selector(||"workflow-store-empty".into())))
            .children(entries)
    }
}

fn tags(values: &[String]) -> String {
    if values.is_empty() {
        String::new()
    } else {
        format!(" · {}", values.join(" · "))
    }
}
