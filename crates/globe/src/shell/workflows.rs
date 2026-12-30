//! Local workflow definitions, runs and decisions all use the same host
//! commands as the CLI. A draft never starts an agent.
mod approval;
mod editor;
mod hooks;
mod timers;
mod view;

use super::{Panel, Shell};
use crate::{
    press::{Fixed, Serial},
    ui::{self, button},
};
use editor::Editor;
use globe_engine::engine::{
    cli::{
        Command, Reply,
        workflows::{
            Action as Request, Change, Definition, ScheduleRequest, Snapshot, Timer, TimerChange,
        },
    },
    space_id,
};
use gpui::{prelude::*, *};
use jiff::tz::TimeZone;
use std::time::Duration;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Needs,
    Runs,
    Definitions,
    Schedules,
    Hooks,
}

#[derive(Default)]
pub(super) struct Workflows {
    snapshot: Option<Box<Snapshot>>,
    tab: Option<Tab>,
    zone: Option<TimeZone>,
    editor: Option<Editor>,
    error: Option<String>,
    request: Option<Task<()>>,
    refresh: Option<Task<()>>,
    writing: bool,
    store: bool,
    remove: Option<String>,
    copied: Option<String>,
}

impl Shell {
    pub(super) fn open_workflows(&mut self, cx: &mut Context<Self>) {
        if self.workflows.editor.is_some() {
            return;
        }
        let action = match self.workflows.snapshot.as_ref() {
            _ if self.workflows.store => Request::Store {
                prefix: String::new(),
            },
            Some(snapshot) if snapshot.detail.is_some() => Request::Show {
                run_id: snapshot
                    .detail
                    .as_ref()
                    .expect("selected run")
                    .run
                    .run_id
                    .clone(),
            },
            Some(snapshot) if snapshot.definition.is_some() => {
                let def = snapshot.definition.as_ref().expect("selected definition");
                Request::Get {
                    name: def.name.clone(),
                    version: Some(def.version),
                }
            }
            _ => Request::List,
        };
        self.workflow_request(action, cx);
    }

    fn workflow_request(&mut self, action: Request, cx: &mut Context<Self>) {
        if self.workflows.writing {
            return;
        }
        self.workflows.refresh = None;
        let Some((data, build)) = self.host.share_address() else {
            self.workflows.error =
                Some("Waiting for the local Globe host. Refresh after it reconnects.".into());
            cx.notify();
            return;
        };
        let copy_id = match &action {
            Request::Hooks { id } => id.clone(),
            _ => None,
        };
        let state = &mut self.workflows;
        state.copied = None;
        state.writing = !matches!(
            action,
            Request::List | Request::Get { .. } | Request::Show { .. } | Request::Store { .. }
        );
        let store = matches!(
            action,
            Request::Store { .. } | Request::Put { .. } | Request::Remove { .. }
        );
        state.error = None;
        state.remove = None;
        let tab = match action {
            Request::Define { .. } | Request::Delete { .. } => Some(Tab::Definitions),
            Request::Start { .. } => Some(Tab::Runs),
            Request::Schedule(_) | Request::Timer { .. } => Some(Tab::Schedules),
            Request::CreateHook { .. } | Request::Hook { .. } => Some(Tab::Hooks),
            _ => None,
        };
        let scroll = state.writing
            || store != state.store
            || matches!(&action,Request::Show {run_id} if state.snapshot.as_ref().and_then(|s|s.detail.as_ref()).is_some_and(|d| &d.run.run_id != run_id))
            || matches!(action, Request::List)
                && state
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.detail.is_some() || s.definition.is_some())
            || matches!(action, Request::Get { .. } | Request::Show { .. })
                && state
                    .snapshot
                    .as_ref()
                    .is_some_and(|s| s.detail.is_none() && s.definition.is_none());
        state.request = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let stream = globe_host::connect(&data)
                        .map_err(|e| format!("Cannot reach the local host. {e}"))?;
                    match Command::Workflows(Box::new(action)).request(stream, build)? {
                        Reply::Workflows(snapshot) => Ok((snapshot, TimeZone::system())),
                        _ => Err("The host returned an unexpected workflow response.".to_owned()),
                    }
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let state = &mut shell.workflows;
                state.request = None;
                state.writing = false;
                match result {
                    Ok((snapshot, _)) if copy_id.is_some() => {
                        if shell.panel == Some(Panel::Workflows)
                            && state.tab == Some(Tab::Hooks)
                            && let Some(item) = snapshot.hooks.first()
                            && copy_id.as_ref() == Some(&item.id)
                            && let Some(path) = &item.path
                            && state.snapshot.as_ref().is_some_and(|s| {
                                s.hooks
                                    .iter()
                                    .any(|h| h.id == item.id && h.revision == item.revision)
                            })
                        {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                path.expose().to_owned(),
                            ));
                            state.copied = copy_id;
                        } else {
                            state.error =
                                Some("Refresh the webhook before copying its path.".into());
                        }
                        shell.refresh_workflows_later(cx);
                    }
                    Ok((snapshot, zone)) => {
                        state.snapshot = Some(snapshot);
                        state.store = store;
                        state.zone = Some(zone);
                        state.error = None;
                        state.editor = None;
                        state.tab = tab.or(state.tab);
                        if scroll && shell.panel == Some(Panel::Workflows) {
                            shell.page_scroll.set_offset(Point::default());
                        }
                        shell.refresh_workflows_later(cx);
                    }
                    Err(error) => state.error = Some(error),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn refresh_workflows_later(&mut self, cx: &mut Context<Self>) {
        let Some(snapshot) = &self.workflows.snapshot else {
            return;
        };
        if self.panel != Some(Panel::Workflows)
            || self.workflows.editor.is_some()
            || self.workflows.store
            || snapshot.definition.is_some()
            || cx.background_executor().is_test()
        {
            return;
        }
        let live = snapshot.runs.iter().any(|run| {
            run.cancelling
                || snapshot.enabled
                    && !run.status.ended()
                    && !run.uncertain
                    && run.progress.step.as_ref().is_some_and(|s| {
                        s.status == globe_engine::engine::cli::workflows::StepStatus::Running
                            && !matches!(s.kind.as_str(), "ask" | "invoke")
                    })
        });
        let delay = if live {
            Duration::from_secs(2)
        } else if snapshot.enabled && snapshot.hooks.iter().any(|h| !h.paused) {
            Duration::from_secs(15)
        } else if snapshot.enabled
            && let Some(next) = snapshot.timers.iter().filter_map(Timer::due).min()
        {
            let wait = (next - jiff::Timestamp::now().as_millisecond()).clamp(2_000, 60_000);
            Duration::from_millis(wait as u64)
        } else {
            return;
        };
        self.workflows.refresh = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |s, cx| {
                if s.panel == Some(Panel::Workflows)
                    && s.workflows.editor.is_none()
                    && s.workflows.remove.is_none()
                {
                    s.open_workflows(cx);
                }
            });
        }));
    }

    fn workflow_project(&self, id: &str) -> String {
        self.spaces
            .iter()
            .find(|space| space_id(&space.project.root) == id)
            .map(|space| space.project.name())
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
fn heading(text: impl Into<SharedString>) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(px(15.))
        .text_color(ui::STRONG)
        .child(text.into())
}
