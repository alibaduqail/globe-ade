use super::*;
use globe_engine::engine::cli::schedules::Schedule;
use gpui_component::input::{Input, InputState};
use jiff::Timestamp;

const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

#[derive(Clone, Copy, PartialEq)]
enum Frequency {
    Declared(usize),
    Once,
    Interval,
    Daily,
}

pub(super) struct Timing {
    pub(super) reviewed: Box<Definition>,
    frequency: Frequency,
    once: Entity<InputState>,
    minutes: Entity<InputState>,
    daily: Entity<InputState>,
    days: u8,
}

fn local(ms: i64, zone: Option<&TimeZone>) -> String {
    let (Ok(at), Some(zone)) = (Timestamp::from_millisecond(ms), zone) else {
        return "Time unavailable".into();
    };
    at.to_zoned(zone.clone())
        .strftime("%Y-%m-%d %H:%M")
        .to_string()
}

impl Timing {
    pub(super) fn new(
        definition: Definition,
        zone: Option<&TimeZone>,
        window: &mut Window,
        cx: &mut Context<Shell>,
    ) -> Self {
        let mut field = |value: String| {
            cx.new(|cx| {
                let mut field = InputState::new(window, cx);
                field.set_value(value, window, cx);
                field
            })
        };
        let later = Timestamp::now().as_millisecond() + 3_600_000;
        Self {
            frequency: if definition.declared_schedules().is_empty() {
                Frequency::Interval
            } else {
                Frequency::Declared(0)
            },
            reviewed: Box::new(definition),
            once: field(local(later, zone)),
            minutes: field("60".into()),
            daily: field("09:00".into()),
            days: 127,
        }
    }

    pub(super) fn schedule(&self, cx: &App) -> Result<Schedule, String> {
        match self.frequency {
            Frequency::Declared(i) => Ok(self.reviewed.declared_schedules()[i].clone()),
            Frequency::Once => {
                Schedule::choose(Some(self.once.read(cx).value().trim()), None, None, None)
            }
            Frequency::Interval => {
                let minutes = self
                    .minutes
                    .read(cx)
                    .value()
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "Enter a positive number of minutes.")?;
                Schedule::choose(None, Some(minutes), None, None)
            }
            Frequency::Daily => {
                let days = (0_u8..7)
                    .filter(|i| self.days & (1 << i) != 0)
                    .collect::<Vec<_>>();
                Schedule::choose(
                    None,
                    None,
                    Some(self.daily.read(cx).value().trim()),
                    Some(&days),
                )
            }
        }
    }

    pub(super) fn view(&self, busy: bool, cx: &Context<Shell>) -> Div {
        let choice = |id: String, label: String, frequency| {
            button(id, label.clone())
                .small()
                .selected(self.frequency == frequency)
                .when(busy, |b| b.off("Waiting for the host…"))
                .acts_on((self.minutes.entity_id(), label))
                .on_click(cx.listener(move |s, _, _, cx| {
                    if let Some(Editor::Start {
                        timing: Some(t), ..
                    }) = &mut s.workflows.editor
                    {
                        t.frequency = frequency;
                        cx.notify();
                    }
                }))
        };
        let mut form = column();
        let declared = self.reviewed.declared_schedules();
        if !declared.is_empty() {
            let choices = declared.iter().enumerate().map(|(i, schedule)| {
                choice(
                    format!("workflow-trigger-{i}"),
                    describe(schedule, None),
                    Frequency::Declared(i),
                )
            });
            form = form
                .child(hint(
                    "Choose one schedule from the definition or set a custom time.",
                ))
                .child(row().children(choices))
                .child(hint("Custom time"));
        }
        let frequencies = [
            (Frequency::Once, "Once"),
            (Frequency::Interval, "Interval"),
            (Frequency::Daily, "Time of day"),
        ];
        let modes = row().children(frequencies.into_iter().map(|(frequency, label)| {
            choice(
                format!("workflow-frequency-{label}"),
                label.into(),
                frequency,
            )
        }));
        let form = form.child(modes);
        let (label, field, note) = match self.frequency {
            Frequency::Declared(i) => {
                let schedule = &declared[i];
                let note = if matches!(schedule, Schedule::Fixed { .. }) {
                    "Times are local. Runs more than ten minutes late are skipped."
                } else {
                    "The first run starts after one interval. Missed intervals start a single run."
                };
                return form.child(hint(format!(
                    "{}. {note} The local host can run after windows close.",
                    describe(schedule, None)
                )));
            }
            Frequency::Once => (
                "Local date and time · YYYY-MM-DD HH:MM",
                &self.once,
                "A missed run starts when the host wakes.",
            ),
            Frequency::Interval => (
                "Minutes between runs",
                &self.minutes,
                "After sleep, missed intervals start a single run.",
            ),
            Frequency::Daily => (
                "Local time · HH:MM",
                &self.daily,
                "Runs more than ten minutes late are skipped.",
            ),
        };
        form.child(hint(label))
            .child(Input::new(field).aria_label(label).disabled(busy).w_full())
            .when(self.frequency == Frequency::Daily, |d| {
                d.child(row().children(DAYS.into_iter().enumerate().map(|(i, day)| {
                    let bit = 1 << i;
                    button(format!("workflow-weekday-{i}"), day)
                        .small()
                        .selected(self.days & bit != 0)
                        .when(busy, |b| b.off("Waiting for the host…"))
                        .acts_on((self.daily.entity_id(), day))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            if let Some(Editor::Start {
                                timing: Some(t), ..
                            }) = &mut s.workflows.editor
                            {
                                t.days ^= bit;
                                cx.notify();
                            }
                        }))
                })))
            })
            .child(hint(format!(
                "{note} The local host can run after windows close."
            )))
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
                DAYS.iter()
                    .enumerate()
                    .filter_map(|(i, d)| (weekdays & (1 << i) != 0).then_some(*d))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            format!("{days} at {hour:02}:{minute:02}")
        }
    }
}

impl Shell {
    pub(super) fn workflow_schedules(&self, snapshot: &Snapshot, cx: &Context<Self>) -> Div {
        if snapshot.timers.is_empty() {
            return view::card()
                .debug_selector(|| "workflow-timers-empty".into())
                .child(heading("No scheduled workflows"))
                .child(hint("Open a definition and choose Schedule to set a time."));
        }
        column()
            .child(hint("Times are local. Pausing skips future runs until you resume. Runs already in progress continue."))
            .children(snapshot.timers.iter().enumerate().map(|(i, timer)| self.workflow_timer_card(i, timer, snapshot, cx)))
    }

    fn workflow_timer_card(
        &self,
        i: usize,
        timer: &Timer,
        snapshot: &Snapshot,
        cx: &Context<Self>,
    ) -> Div {
        let busy = self.workflows.writing;
        let zone = self.workflows.zone.as_ref();
        let id = timer.id.clone();
        let selected = (id.clone(), Serial(timer.revision as usize));
        let status = match timer.next_ms {
            None => "Finished".to_owned(),
            Some(_) if timer.paused => "Paused".to_owned(),
            Some(_) if !snapshot.enabled => "Disabled".to_owned(),
            Some(next) => format!("Next · {}", local(next, zone)),
        };
        let mut actions = row();
        if timer.next_ms.is_some() {
            let (verb, label, change) = if timer.paused {
                ("resume", "Resume", TimerChange::Resume)
            } else {
                ("pause", "Pause", TimerChange::Pause)
            };
            let action = timer.change(change);
            actions = actions.child(
                button(format!("workflow-{verb}-{i}"), label)
                    .small()
                    .when(busy, |b| b.off("Waiting for the host…"))
                    .when(timer.paused && !snapshot.enabled, |b| {
                        b.off("Enable workflows to resume this schedule.")
                    })
                    .acts_on(selected.clone())
                    .on_click(
                        cx.listener(move |s, _, _, cx| s.workflow_request(action.clone(), cx)),
                    ),
            );
        }
        if let Some(run_id) = timer
            .last_run_id
            .as_ref()
            .filter(|id| snapshot.runs.iter().any(|run| &run.run_id == *id))
        {
            actions = actions.child(
                button(format!("workflow-last-run-{i}"), "Last run")
                    .small()
                    .when(busy, |b| b.off("Waiting for the host…"))
                    .acts_on(run_id.clone())
                    .on_click(cx.listener(|s, id: &String, _, cx| {
                        s.workflow_request(Request::Show { run_id: id.clone() }, cx)
                    })),
            );
        }
        actions = actions.child(
            button(format!("workflow-unschedule-{i}"), "Remove")
                .small()
                .quiet()
                .when(busy, |b| b.off("Waiting for the host…"))
                .acts_on(selected.clone())
                .on_click(cx.listener(|s, (id, _): &(String, Serial), _, cx| {
                    s.workflows.remove = Some(id.clone());
                    cx.notify();
                })),
        );
        let mut card = view::card()
            .child(
                row()
                    .justify_between()
                    .child(heading(format!("{} · v{}", timer.workflow, timer.version)))
                    .child(hint(status)),
            )
            .child(hint(describe(&timer.schedule, zone)))
            .when_some(timer.project.as_deref(), |d, project| {
                d.child(hint(format!(
                    "Supervised · {}",
                    self.workflow_project(project)
                )))
            })
            .when_some(timer.subject.as_deref(), |d, subject| {
                d.child(hint(subject.to_owned()))
            })
            .when_some(timer.last_scheduled_ms, |d, ms| {
                d.child(hint(format!("Last scheduled run · {}", local(ms, zone))))
            })
            .when_some(timer.skipped_ms, |d, ms| {
                d.child(hint(format!("Skipped · {}", local(ms, zone))))
            })
            .when_some(timer.error.clone(), |d, error| {
                d.child(hint(error).text_color(ui::DANGER))
            })
            .child(actions);
        if self.workflows.remove.as_ref() == Some(&id) {
            let action = timer.change(TimerChange::Remove);
            card = card
                .child(hint("Remove this schedule? Its runs stay in history."))
                .child(
                    row().child(self.keep_workflow(cx)).child(
                        button("workflow-unschedule-confirm", "Remove schedule")
                            .small()
                            .danger()
                            .acts_on(selected)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.workflow_request(action.clone(), cx)
                            })),
                    ),
                );
        }
        card
    }
}
