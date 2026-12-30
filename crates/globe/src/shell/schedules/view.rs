use super::*;

impl Shell {
    pub(in crate::shell) fn schedule_view(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.schedules;
        if let Some(form) = &state.editor {
            return form.view(self, cx);
        }
        let name = self.spaces[self.active].project.name();
        column().gap(px(16.))
            .child(row().justify_between()
                .child(button("schedule-new", "New task").main()
                    .when(!state.loaded || state.writing || self.placeholder,
                        |b| b.off("Open a local project and connect to the host first."))
                    .acts_on(self.spaces[self.active].project.root.clone())
                    .on_click(cx.listener(|s, _, w, cx| s.edit_schedule(None, None, w, cx))))
                .child(button("schedule-refresh", "Refresh").small()
                    .when(state.request.is_some(), |b| b.off("Refreshing…"))
                    .acts_on(Fixed).on_click(cx.listener(|s, _, _, cx| s.open_schedules(cx)))))
            .child(hint(format!("New tasks run in {name}. All times are local to this Mac. Pause a task to prevent future runs. Quit Globe to stop the local host.")))
            .when_some(state.error.as_ref(), |d, error| d.child(hint(error.clone()).text_color(ui::DANGER)))
            .when(!state.loaded && state.error.is_none(), |d| d.child(hint("Loading scheduled tasks…")))
            .when(state.loaded && state.tasks.is_empty(), |d| d.child(
                column().rounded(px(12.)).p(px(20.)).bg(ui::RAISED)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("No scheduled tasks"))
                    .child(hint("Send a prompt once, at a regular interval or on selected weekdays. Each run can start a new thread or continue a conversation."))))
            .children(state.tasks.iter().map(|task| self.schedule_card(task, cx)))
    }

    fn schedule_card(&self, task: &ScheduledTask, cx: &Context<Self>) -> Div {
        let state = &self.schedules;
        let expanded = state.expanded.as_ref() == Some(&task.id);
        let removing = state.remove.as_ref() == Some(&task.id);
        let running = task.history.first().is_some_and(|r| r.status.active());
        let next = match task.state {
            State::Active { next_ms } => format!("Next · {}", local(next_ms, state.zone.as_ref())),
            State::Paused => "Paused".to_owned(),
            State::Finished => "Finished".to_owned(),
        };
        let id = &task.id;
        let edit = button(format!("schedule-edit-{id}"), "Edit")
            .small()
            .when(running || state.writing, |b| {
                b.off("Finish or cancel the active run before editing.")
            })
            .acts_on((id.clone(), Serial(task.revision as usize)))
            .on_click(
                cx.listener(|shell, (id, revision): &(String, Serial), w, cx| {
                    let task = shell
                        .schedules
                        .tasks
                        .iter()
                        .find(|t| t.id == *id && t.revision as usize == revision.0)
                        .cloned();
                    if let Some(task) = task {
                        shell.edit_schedule(Some(&task), None, w, cx);
                    }
                }),
            );
        let command = |label: &'static str, change: Change| {
            let request = task.change(change);
            button(format!("schedule-{label}-{id}"), label)
                .small()
                .when(state.writing, |b| b.off("Waiting for the host…"))
                .acts_on(((id.clone(), Serial(task.revision as usize)), label))
                .on_click(
                    cx.listener(move |shell, _, _, cx| shell.schedule_request(request.clone(), cx)),
                )
        };
        let menu = if removing {
            row()
                .child(hint(
                    "Delete this task and its run history? Threads will stay.",
                ))
                .child(
                    button(format!("schedule-keep-{id}"), "Keep")
                        .small()
                        .acts_on(id.clone())
                        .on_click(cx.listener(|s, _, _, cx| {
                            s.schedules.remove = None;
                            cx.notify();
                        })),
                )
                .child(command("Delete task", Change::Remove).danger())
        } else {
            row()
                .child(
                    command("Run now", Change::Run)
                        .tip("Send one extra prompt and keep the original schedule.")
                        .when(running, |b| b.off("A run is in progress.")),
                )
                .when(matches!(task.state, State::Active { .. }), |d| {
                    d.child(command("Pause", Change::Pause))
                })
                .when(task.state == State::Paused, |d| {
                    d.child(command("Resume", Change::Resume))
                })
                .child(edit)
                .child(
                    button(
                        format!("schedule-history-{id}"),
                        if expanded { "Hide details" } else { "Details" },
                    )
                    .small()
                    .selected(expanded)
                    .acts_on(id.clone())
                    .on_click(cx.listener(move |s, id: &String, _, cx| {
                        s.schedules.expanded = (!expanded).then(|| id.clone());
                        cx.notify();
                    })),
                )
                .child(
                    button(format!("schedule-remove-{id}"), "Delete")
                        .small()
                        .quiet()
                        .when(running || state.writing, |b| {
                            b.off("Finish or cancel the active run before deleting.")
                        })
                        .acts_on(id.clone())
                        .on_click(cx.listener(|s, id: &String, _, cx| {
                            s.schedules.remove = Some(id.clone());
                            cx.notify();
                        })),
                )
        };
        column()
            .rounded(px(12.))
            .p(px(14.))
            .bg(ui::RAISED)
            .child(
                row()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(task.spec.title.clone()),
                    )
                    .child(
                        hint(next).when(task.state == State::Paused, |d| d.text_color(ui::WARNING)),
                    ),
            )
            .child(hint(format!(
                "{} · {} · {}",
                self.schedule_project(&task.spec.project),
                describe(&task.spec.schedule, state.zone.as_ref()),
                task.spec.model.provider.name()
            )))
            .when(!expanded, |d| {
                d.when_some(task.history.first(), |d, run| {
                    d.child(self.run_row(task, run, cx))
                })
            })
            .child(menu)
            .when(expanded, |d| {
                let target = match &task.spec.destination {
                    Destination::New { worktree: true, .. } => {
                        "New thread in a worktree".to_owned()
                    }
                    Destination::New {
                        worktree: false, ..
                    } => "New thread in the project folder".to_owned(),
                    Destination::Thread { thread } => self
                        .engine
                        .thread(thread)
                        .map(|t| t.read(|t| format!("Continue · {}", t.record().heading())))
                        .unwrap_or_else(|| "Unavailable thread".into()),
                };
                d.child(hint(format!(
                    "{target} · {}",
                    task.spec.model.id.as_deref().unwrap_or("Provider default")
                )))
                .child(
                    div()
                        .bg(ui::SUNKEN)
                        .p(px(10.))
                        .rounded(px(8.))
                        .child(task.spec.prompt.clone()),
                )
                .child(div().font_weight(FontWeight::SEMIBOLD).child("Recent runs"))
                .when(task.history.is_empty(), |d| {
                    d.child(hint("This task hasn’t run yet."))
                })
                .children(task.history.iter().map(|run| self.run_row(task, run, cx)))
            })
    }

    fn run_row(&self, task: &ScheduledTask, run: &Run, cx: &Context<Self>) -> Div {
        let when = local(run.started_ms, self.schedules.zone.as_ref());
        let source = if run.due_ms.is_some() {
            "Scheduled"
        } else {
            "Manual"
        };
        let open = run
            .thread
            .as_ref()
            .filter(|id| self.engine.thread(id).is_some());
        let id = &run.id;
        let mut details = column().gap(px(4.)).child(
            row()
                .child(
                    hint(run.status.label())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(match run.status {
                            Status::Completed => ui::GOOD,
                            Status::Failed(_) | Status::Unknown => ui::DANGER,
                            Status::Waiting => ui::WARNING,
                            _ => ui::STRONG,
                        }),
                )
                .child(hint(format!("{source} · {when}")))
                .when_some(open, |d, thread| {
                    d.child(
                        button(format!("schedule-open-{id}"), "Open thread")
                            .quiet()
                            .small()
                            .acts_on(thread.clone())
                            .on_click(cx.listener(|s, thread: &String, w, cx| {
                                s.close_settings(w, cx);
                                s.open_told(thread.clone(), w, cx);
                            })),
                    )
                })
                .when(run.status.active() && run.status != Status::Starting, |d| {
                    let request = task.change(Change::Cancel {
                        run: run.id.clone(),
                    });
                    d.child(
                        button(format!("schedule-cancel-{id}"), "Cancel run")
                            .small()
                            .danger()
                            .when(self.schedules.writing, |b| b.off("Waiting for the host…"))
                            .acts_on(id.clone())
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.schedule_request(request.clone(), cx);
                            })),
                    )
                }),
        );
        match &run.status {
            Status::Failed(error) => details = details.child(hint(error.clone()).text_color(ui::DANGER)),
            Status::Unknown => details = details.child(hint("Check the conversation before trying again. Globe won’t resend this occurrence.").text_color(ui::WARNING)),
            _ => {}
        }
        details
    }
}

fn describe(schedule: &Schedule, zone: Option<&TimeZone>) -> String {
    match *schedule {
        Schedule::Once { at_ms } => format!("Once · {}", local(at_ms, zone)),
        Schedule::Interval { minutes: 1 } => "Every minute".into(),
        Schedule::Interval { minutes } => format!("Every {minutes} minutes"),
        Schedule::Fixed {
            hour,
            minute,
            weekdays,
        } => {
            let days = if weekdays == 127 {
                "Daily".to_owned()
            } else {
                editor::DAYS
                    .iter()
                    .enumerate()
                    .filter_map(|(n, day)| (weekdays & (1 << n) != 0).then_some(*day))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            format!("{days} at {hour:02}:{minute:02}")
        }
    }
}
