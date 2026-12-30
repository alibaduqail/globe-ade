//! A draft never schedules anything until the user confirms it. All writes,
//! including manual runs, use the same local host commands as the CLI.
mod editor;
mod view;

use super::{Panel, Shell};
use crate::{
    press::{Fixed, Serial},
    ui::{self, button},
};
use editor::Editor;
use globe_engine::{
    accounts::Provider,
    engine::{
        cli::{
            Command, Reply,
            schedules::{
                Action as Request, Change, Destination, Run, Schedule, Spec, State, Status,
                Task as ScheduledTask,
            },
        },
        space_id,
    },
    models::Model,
};
use gpui::{prelude::*, *};
use jiff::{Timestamp, tz::TimeZone};
use std::time::Duration;

#[derive(Default)]
pub(super) struct Schedules {
    tasks: Vec<ScheduledTask>,
    loaded: bool,
    zone: Option<TimeZone>,
    editor: Option<Editor>,
    expanded: Option<String>,
    remove: Option<String>,
    error: Option<String>,
    writing: bool,
    request: Option<Task<()>>,
    refresh: Option<Task<()>>,
}

impl Shell {
    pub(super) fn open_schedules(&mut self, cx: &mut Context<Self>) {
        self.schedule_request(Request::List, cx);
    }

    pub(super) fn propose_schedule(
        &mut self,
        spec: Spec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.welcome.is_some()
            || self.overlaid()
            || self.profile.is_some()
            || self.schedules.editor.is_some()
            || self.schedules.writing
            || self.panel.is_some_and(|p| p != Panel::Schedules)
        {
            return Err("Finish the open dialog or scheduled task draft, then try again.".into());
        }
        let Destination::Thread { thread } = &spec.destination else {
            return Err("A proposed schedule must target its own thread.".into());
        };
        let here = self.spaces.iter().any(|s| {
            space_id(&s.project.root) == spec.project
                && s.threads.iter().any(|t| t.read(cx).id() == thread)
        });
        if !here {
            return Err("The originating thread is no longer available.".into());
        }
        self.open_panel(Panel::Schedules, window, cx);
        self.edit_schedule(None, Some(spec), window, cx);
        Ok(())
    }

    fn schedule_request(&mut self, action: Request, cx: &mut Context<Self>) {
        if self.schedules.writing {
            return;
        }
        self.schedules.refresh = None;
        let Some((data, build)) = self.host.share_address() else {
            self.schedules.error =
                Some("Waiting for the local Globe host. Refresh after it reconnects.".into());
            cx.notify();
            return;
        };
        let state = &mut self.schedules;
        state.writing = !matches!(action, Request::List);
        if state.writing {
            state.error = None;
            state.remove = None;
        }
        let save = matches!(
            action,
            Request::Create { .. }
                | Request::Change {
                    change: Change::Edit(_),
                    ..
                }
        );
        let reveal = match &action {
            Request::Change {
                id,
                change: Change::Run,
                ..
            } => Some(id.clone()),
            _ => None,
        };
        state.request = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let stream = globe_host::connect(&data)
                        .map_err(|e| format!("Cannot reach the local host. {e}"))?;
                    let reply = Command::Schedules(Box::new(action)).request(stream, build)?;
                    match reply {
                        Reply::Schedules(tasks) => Ok((tasks, TimeZone::system())),
                        _ => Err("The host returned an unexpected response.".to_owned()),
                    }
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let state = &mut shell.schedules;
                state.request = None;
                state.writing = false;
                match result {
                    Ok((tasks, zone)) => {
                        state.tasks = tasks;
                        state.zone = Some(zone);
                        state.loaded = true;
                        state.error = None;
                        if save {
                            state.editor = None;
                            if shell.panel == Some(Panel::Schedules) {
                                shell.page_scroll.set_offset(Point::default());
                            }
                        }
                        if reveal.is_some() {
                            state.expanded = reveal;
                        }
                        shell.refresh_schedules_later(cx);
                    }
                    Err(error) => state.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn refresh_schedules_later(&mut self, cx: &mut Context<Self>) {
        if self.panel != Some(Panel::Schedules)
            || self.schedules.editor.is_some()
            || cx.background_executor().is_test()
        {
            return;
        }
        let now = Timestamp::now().as_millisecond();
        let Some(delay) = self
            .schedules
            .tasks
            .iter()
            .filter_map(|task| {
                if task.history.first().is_some_and(|run| run.status.active()) {
                    Some(2_000)
                } else if let State::Active { next_ms } = task.state {
                    Some((next_ms - now).clamp(2_000, 60_000))
                } else {
                    None
                }
            })
            .min()
        else {
            return;
        };
        self.schedules.refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(delay as u64))
                .await;
            let _ = this.update(cx, |shell, cx| {
                if shell.panel == Some(Panel::Schedules) && shell.schedules.editor.is_none() {
                    shell.open_schedules(cx);
                }
            });
        }));
    }

    fn schedule_project(&self, id: &str) -> String {
        self.spaces
            .iter()
            .find(|s| space_id(&s.project.root) == id)
            .map(|s| s.project.name())
            .unwrap_or_else(|| "Unavailable project".into())
    }
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(6.))
}

fn column() -> Div {
    div().w_full().flex().flex_col().gap(px(10.))
}

fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(ui::MUTED)
        .child(text.into())
}

fn local(ms: i64, zone: Option<&TimeZone>) -> String {
    Timestamp::from_millisecond(ms)
        .map(|time| {
            time.to_zoned(zone.cloned().unwrap_or_else(TimeZone::system))
                .strftime("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|_| "Unknown time".into())
}
