use super::*;
use gpui_component::input::{
    IndentInline, Input, InputEvent, InputState, OutdentInline, Textarea, TextareaState,
};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Frequency {
    Once,
    Interval,
    Fixed,
}

pub(super) const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

struct Conversation {
    id: String,
    name: String,
    model: Model,
}

pub(super) struct Editor {
    id: String,
    revision: Option<u64>,
    proposed: bool,
    project: String,
    title: Entity<InputState>,
    prompt: Entity<TextareaState>,
    frequency: Frequency,
    once: Entity<InputState>,
    interval: Entity<InputState>,
    time: Entity<InputState>,
    days: u8,
    target: Destination,
    provider: Option<Provider>,
    model: Entity<InputState>,
    conversations: Vec<Conversation>,
    picking: bool,
}

impl Shell {
    pub(super) fn edit_schedule(
        &mut self,
        task: Option<&ScheduledTask>,
        proposal: Option<Spec>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let project = &self.spaces[self.active].project;
        let proposed = proposal.is_some();
        let later = Timestamp::now().as_millisecond() + 3_600_000;
        let spec = proposal
            .or_else(|| task.map(|task| task.spec.clone()))
            .unwrap_or_else(|| Spec {
                project: space_id(&project.root),
                title: String::new(),
                prompt: String::new(),
                model: project.profile.model.clone(),
                schedule: Schedule::Once { at_ms: later },
                destination: Destination::New {
                    worktree: false,
                    plan: false,
                },
            });

        let mut conversations = Vec::new();
        let catalog = self.engine.models();
        if let Some(space) = self
            .spaces
            .iter()
            .find(|s| space_id(&s.project.root) == spec.project)
        {
            for (index, chat) in space.threads.iter().enumerate() {
                let id = chat.read(cx).id();
                let Some(handle) = self.engine.thread(id) else {
                    continue;
                };
                let Some(choice) = handle.read(|thread| {
                    thread.accepts_scheduled_prompts().then(|| Conversation {
                        id: id.to_owned(),
                        name: thread.record().heading().into_owned(),
                        model: thread.model(&catalog),
                    })
                }) else {
                    continue;
                };
                if index == space.selected {
                    conversations.insert(0, choice);
                } else {
                    conversations.push(choice);
                }
            }
        }
        if let Destination::Thread { thread } = &spec.destination {
            if let Some(found) = conversations.iter_mut().find(|t| &t.id == thread) {
                found.model = spec.model.clone();
            } else {
                conversations.push(Conversation {
                    id: thread.clone(),
                    name: "Unavailable thread".into(),
                    model: spec.model.clone(),
                });
            }
        }

        let mut input = |placeholder: &'static str, value: String| {
            let field = cx.new(|cx| {
                let mut field = InputState::new(window, cx).placeholder(placeholder);
                field.set_value(value, window, cx);
                field
            });
            cx.subscribe_in(&field, window, |_, _, event: &InputEvent, w, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    w.focus_next(cx);
                }
            })
            .detach();
            field
        };
        let title = input("Task name", spec.title);
        let built_in = spec.model.provider != Provider::Acp && spec.model.backend.is_none();
        let model = input(
            "Provider default",
            if built_in {
                spec.model.id.unwrap_or_default()
            } else {
                String::new()
            },
        );
        let mut date = later;
        let mut minutes = 60;
        let mut clock = "09:00".to_owned();
        let mut days = 127;
        let frequency = match spec.schedule {
            Schedule::Once { at_ms } => {
                date = at_ms;
                Frequency::Once
            }
            Schedule::Interval { minutes: every } => {
                minutes = every;
                Frequency::Interval
            }
            Schedule::Fixed {
                hour,
                minute,
                weekdays,
            } => {
                clock = format!("{hour:02}:{minute:02}");
                days = weekdays;
                Frequency::Fixed
            }
        };
        let once = input(
            "YYYY-MM-DD HH:MM",
            local(date, self.schedules.zone.as_ref()),
        );
        let interval = input("Minutes", minutes.to_string());
        let time = input("HH:MM", clock);
        let prompt = cx.new(|cx| {
            let mut field = TextareaState::new(window, cx)
                .auto_grow(3, 10)
                .placeholder("What should the agent do?");
            field.set_value(spec.prompt, window, cx);
            field
        });
        title.focus_handle(cx).focus(window, cx);
        self.schedules.refresh = None;
        self.schedules.error = None;
        self.schedules.remove = None;
        self.schedules.editor = Some(Editor {
            id: task
                .map(|t| t.id.clone())
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            revision: task.map(|t| t.revision),
            project: spec.project,
            proposed,
            title,
            prompt,
            frequency,
            once,
            interval,
            time,
            days,
            target: spec.destination,
            provider: built_in.then_some(spec.model.provider),
            model,
            conversations,
            picking: false,
        });
        self.page_scroll.set_offset(Point::default());
        cx.notify();
    }

    fn save_schedule(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &self.schedules.editor else {
            return;
        };
        match editor.request(cx) {
            Ok(request) => self.schedule_request(request, cx),
            Err(error) => {
                self.schedules.error = Some(error);
                cx.notify();
            }
        }
    }
}

impl Editor {
    fn conversation(&self) -> Option<&Conversation> {
        let Destination::Thread { thread } = &self.target else {
            return None;
        };
        self.conversations.iter().find(|row| row.id == *thread)
    }

    fn request(&self, cx: &App) -> Result<Request, String> {
        let schedule = match self.frequency {
            Frequency::Once => Schedule::once(&self.once.read(cx).value())?,
            Frequency::Interval => {
                let minutes = self
                    .interval
                    .read(cx)
                    .value()
                    .trim()
                    .parse::<u32>()
                    .ok()
                    .filter(|minutes| *minutes > 0)
                    .ok_or("Enter a positive number of minutes.")?;
                Schedule::Interval { minutes }
            }
            Frequency::Fixed => Schedule::fixed(&self.time.read(cx).value(), self.days)?,
        };
        let model = match &self.target {
            Destination::Thread { .. } => self
                .conversation()
                .ok_or("Choose a supervised thread.")?
                .model
                .clone(),
            Destination::New { .. } => {
                let id = self.model.read(cx).value().trim().to_owned();
                Model {
                    provider: self.provider.ok_or("Choose Claude Code or Codex.")?,
                    backend: None,
                    id: (!id.is_empty()).then_some(id),
                }
            }
        };
        let spec = Spec {
            title: self.title.read(cx).value().trim().to_owned(),
            project: self.project.clone(),
            prompt: self.prompt.read(cx).value().to_string(),
            destination: self.target.clone(),
            model,
            schedule,
        };
        let id = self.id.clone();
        Ok(match self.revision {
            Some(revision) => Request::Change {
                id,
                revision,
                change: Change::Edit(spec),
            },
            None => Request::Create { id, spec },
        })
    }

    fn choice(
        &self,
        label: &'static str,
        selected: bool,
        cx: &Context<Shell>,
        change: impl Fn(&mut Self, &mut Window, &mut Context<Shell>) + 'static,
    ) -> ui::Button {
        button(format!("schedule-{label}"), label)
            .selected(selected)
            .small()
            .acts_on((self.title.entity_id(), label))
            .on_click(cx.listener(move |shell, _, window, cx| {
                if !shell.schedules.writing
                    && let Some(form) = &mut shell.schedules.editor
                {
                    change(form, window, cx);
                    cx.notify();
                }
            }))
    }

    fn frequency_view(&self, busy: bool, cx: &Context<Shell>) -> Div {
        let controls = row().children(
            [
                ("Once", Frequency::Once),
                ("Every interval", Frequency::Interval),
                ("Time of day", Frequency::Fixed),
            ]
            .into_iter()
            .map(|(label, kind)| {
                self.choice(label, self.frequency == kind, cx, move |form, _, _| {
                    form.frequency = kind
                })
            }),
        );
        let (label, field) = match self.frequency {
            Frequency::Once => ("Local date and time  ·  YYYY-MM-DD HH:MM", &self.once),
            Frequency::Interval => ("Repeat every (minutes)", &self.interval),
            Frequency::Fixed => ("Local time  ·  HH:MM", &self.time),
        };
        column()
            .child(controls)
            .child(field_view(
                label,
                Input::new(field).aria_label(label).disabled(busy).w_full(),
            ))
            .when(self.frequency == Frequency::Fixed, |section| {
                section.child(row().children(DAYS.into_iter().enumerate().map(|(i, day)| {
                    let bit = 1 << i;
                    self.choice(day, self.days & bit != 0, cx, move |form, _, _| {
                        form.days ^= bit
                    })
                })))
            })
    }

    fn destination_view(&self, busy: bool, cx: &Context<Shell>) -> Div {
        let existing = self.conversation();
        let mut view = column().child(hint("Destination")).child(row()
            .child(self.choice("New thread", existing.is_none(), cx, |form, _, _| {
                form.picking = false;
                if !matches!(form.target, Destination::New { .. }) {
                    form.target = Destination::New { worktree: false, plan: false };
                }
            }))
            .child(self.choice("Continue a thread", existing.is_some() || self.picking, cx,
                |form, _, _| form.picking = !form.picking)
                .when(self.conversations.is_empty(), |b| b.off("Start a supervised Claude or Codex conversation in this project first."))));
        if self.picking {
            view = view.child(
                column()
                    .id("schedule-threads")
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .children(self.conversations.iter().map(|item| {
                        button(format!("schedule-thread-{}", item.id), item.name.clone())
                            .name(format!("Continue {}", item.name))
                            .small()
                            .selected(existing.is_some_and(|e| e.id == item.id))
                            .acts_on(item.id.clone())
                            .on_click(cx.listener(|s, id: &String, _, cx| {
                                if !s.schedules.writing
                                    && let Some(form) = &mut s.schedules.editor
                                {
                                    form.target = Destination::Thread { thread: id.clone() };
                                    form.picking = false;
                                    cx.notify();
                                }
                            }))
                    })),
            );
        }
        if let Some(item) = existing {
            return view
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .child(item.name.clone()),
                )
                .child(hint(format!(
                    "{} · {}. A busy thread queues the prompt. Approvals still need your input.",
                    item.model.provider.name(),
                    item.model.id.as_deref().unwrap_or("Provider default")
                )));
        }
        let Destination::New { plan, worktree } = self.target else {
            return view;
        };
        view.child(
            row()
                .child(self.choice("Project folder", !worktree, cx, |form, _, _| {
                    if let Destination::New { worktree, .. } = &mut form.target {
                        *worktree = false;
                    }
                }))
                .child(self.choice("New worktree", worktree, cx, |form, _, _| {
                    if let Destination::New { worktree, .. } = &mut form.target {
                        *worktree = true;
                    }
                }))
                .child(self.choice("Plan first", plan, cx, |form, _, _| {
                    if let Destination::New { plan, .. } = &mut form.target {
                        *plan = !*plan;
                    }
                })),
        )
        .child(
            row().children(
                [Provider::Claude, Provider::Codex]
                    .into_iter()
                    .map(|provider| {
                        self.choice(
                            provider.name(),
                            self.provider == Some(provider),
                            cx,
                            move |form, w, cx| {
                                if form.provider != Some(provider) {
                                    form.provider = Some(provider);
                                    form.model
                                        .update(cx, |model, cx| model.set_value("", w, cx));
                                }
                            },
                        )
                    }),
            ),
        )
        .child(field_view(
            "Model ID (optional)",
            Input::new(&self.model)
                .aria_label("Model ID")
                .disabled(busy)
                .w_full(),
        ))
    }

    pub(super) fn view(&self, shell: &Shell, cx: &Context<Shell>) -> Div {
        let state = &shell.schedules;
        let busy = state.writing;
        let save = if busy {
            "Saving…"
        } else if self.revision.is_some() {
            "Save changes"
        } else {
            "Create & enable"
        };
        let header = if self.proposed {
            "Review agent proposal"
        } else if self.revision.is_some() {
            "Edit task"
        } else {
            "New scheduled task"
        };
        column().gap(px(14.))
            .capture_action(cx.listener(|_, _: &IndentInline, w, cx| {
                cx.stop_propagation();
                w.focus_next(cx);
            }))
            .capture_action(cx.listener(|_, _: &OutdentInline, w, cx| {
                cx.stop_propagation();
                w.focus_prev(cx);
            }))
            .child(div().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD)
                .child(format!("{header} · {}", shell.schedule_project(&self.project))))
            .when(self.proposed, |form| form.child(hint("This is an unsaved draft from an agent. Check the prompt, destination and timing before enabling it.").text_color(ui::WARNING)))
            .child(field_view("Name", Input::new(&self.title).aria_label("Task name").disabled(busy).w_full()))
            .child(field_view("Prompt", Textarea::new(&self.prompt).aria_label("Scheduled prompt").disabled(busy).w_full()))
            .child(self.frequency_view(busy, cx))
            .child(self.destination_view(busy, cx))
            .child(hint("Runs use Supervised permissions. The local host can continue after you close the window. An overdue task runs once when Globe resumes."))
            .when_some(state.error.as_ref(), |d, error| d.child(hint(error.clone()).text_color(ui::DANGER)))
            .child(row().justify_end()
                .child(button("schedule-discard", "Cancel").quiet()
                    .when(busy, |b| b.off("Saving…"))
                    .acts_on(self.title.entity_id()).on_click(cx.listener(|s, _, w, cx| {
                        s.schedules.editor = None;
                        s.schedules.error = None;
                        s.page_scroll.set_offset(Point::default());
                        w.focus(&s.focus, cx);
                        s.open_schedules(cx);
                    })))
                .child(button("schedule-save", save).main()
                    .when(busy, |b| b.off("Saving…"))
                    .when(self.picking, |b| b.off("Choose a destination first."))
                    .acts_on(self.title.entity_id()).on_click(cx.listener(|s, _, _, cx| s.save_schedule(cx)))))
    }
}

fn field_view(label: &'static str, input: impl IntoElement) -> Div {
    column().gap(px(5.)).child(hint(label)).child(input)
}
