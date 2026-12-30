//! Only the list of saved visuals lives in the panel. A document is read for a
//! single user action and discarded if the panel, thread or local host changed.
use super::{Page, Panel, Shell};
use crate::{
    chat::{
        Chat,
        visuals::{Latest, Requested},
    },
    press::Serial,
    ui::{self, button},
};
use globe_engine::engine::cli::{
    Command, Reply,
    renders::{Action, Item},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use jiff::{Timestamp, tz::TimeZone};
use std::path::PathBuf;

#[cfg(test)]
mod tests;

#[derive(Default)]
pub(super) struct Renders {
    opening: Option<Target>,
    target: Option<Target>,
    entries: Option<Vec<Entry>>,
    filter: Option<Entity<InputState>>,
    dirty: bool,
    remove: Option<String>,
    revision: usize,
    visible: usize,
    request: Option<Task<()>>,
    notice: Option<Result<&'static str, String>>,
}

struct Target {
    thread: String,
    title: String,
    pane: EntityId,
    selected: EntityId,
}

struct Entry {
    id: String,
    title: String,
    date: String,
}

#[derive(Clone, Copy)]
pub(super) enum Viewer {
    Static,
    Interactive,
}

#[derive(Clone, Copy)]
enum Intent {
    Open(Viewer),
    Copy,
}

enum Operation {
    List,
    Read(String, Intent),
    Delete(String),
}

enum Answer {
    Entries(Vec<Entry>),
    Document(Intent, String),
}

fn answer(operation: &Operation, items: Vec<Item>) -> Result<Answer, String> {
    if let Operation::Read(id, intent) = operation {
        let [item]: [Item; 1] = items.try_into().map_err(|_| "Expected one saved visual.")?;
        if &item.id != id {
            return Err("The host returned a different visual. Refresh the list.".into());
        }
        let html = item
            .html
            .filter(|html| !html.trim().is_empty() && html.len() <= 4 << 20)
            .ok_or("The saved visual is missing or too large.")?;
        return Ok(Answer::Document(*intent, html));
    }
    let zone = TimeZone::system();
    let rows = items
        .into_iter()
        .map(|item| {
            let date = i64::try_from(item.created_ms)
                .ok()
                .and_then(|ms| Timestamp::from_millisecond(ms).ok())
                .map(|time| {
                    time.to_zoned(zone.clone())
                        .strftime("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_else(|| "Unknown time".into());
            Entry {
                id: item.id,
                title: item.title,
                date,
            }
        })
        .collect();
    Ok(Answer::Entries(rows))
}

fn fetch(
    (data, build): (PathBuf, String),
    thread: String,
    action: Action,
) -> Result<Vec<Item>, String> {
    let stream =
        globe_host::connect(&data).map_err(|e| format!("Cannot reach the local host. {e}"))?;
    let command = Command::Renders { thread, action };
    match command.request(stream, build)? {
        Reply::Renders(items) => Ok(items),
        _ => Err("The host returned an unexpected visual response.".to_owned()),
    }
}

impl Shell {
    pub(super) fn bind_visuals(&self, chat: &Entity<Chat>, cx: &mut Context<Self>) {
        cx.subscribe(chat, |shell, chat, request: &Requested, cx| {
            let ticket = request.0;
            let Some(host) = shell.host.share_address() else {
                chat.update(cx, |chat, cx| chat.visual_response(ticket, None, cx));
                return;
            };
            let thread = chat.read(cx).id().to_owned();
            let chat = chat.downgrade();
            let address = host.clone();
            cx.spawn(async move |this, cx| {
                let latest = cx
                    .background_spawn(async move {
                        let rows = fetch(address, thread, Action::List).ok()?;
                        let first = rows.first()?;
                        Some(Latest {
                            id: first.id.clone(),
                            title: first.title.clone(),
                            count: rows.len(),
                        })
                    })
                    .await;
                let _ = this.update(cx, |shell, cx| {
                    if let Some(chat) = chat.upgrade() {
                        let latest =
                            latest.filter(|_| shell.host.share_address().as_ref() == Some(&host));
                        chat.update(cx, |chat, cx| chat.visual_response(ticket, latest, cx));
                    }
                });
            })
            .detach();
        })
        .detach();
    }

    pub(super) fn visuals_changed(
        &mut self,
        thread: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(chat) = self
            .spaces
            .iter()
            .flat_map(|space| &space.threads)
            .find(|chat| chat.read(cx).id() == thread)
        {
            chat.update(cx, |chat, cx| chat.invalidate_visuals(cx));
        }
        if self
            .current_render_target(cx)
            .is_some_and(|target| target.thread == thread)
        {
            if self.renders.request.is_some() {
                self.renders.dirty = true;
            } else {
                self.request_render(Operation::List, window, cx);
            }
        }
    }

    fn render_target(&self, window: &Window, cx: &App) -> Option<Target> {
        let space = self.spaces.get(self.active)?;
        if space.page != Page::Chat || self.server_view().is_some() || self.welcome.is_some() {
            return None;
        }
        let selected = space.threads.get(space.selected)?.entity_id();
        let pane = self.focused_chat(window, cx);
        let chat = pane.read(cx);
        Some(Target {
            thread: chat.id().to_owned(),
            title: chat.summary().title.into_owned(),
            pane: pane.entity_id(),
            selected,
        })
    }

    fn current_render_target(&self, cx: &App) -> Option<&Target> {
        let target = self.renders.target.as_ref()?;
        let space = self.spaces.get(self.active)?;
        if self.panel != Some(Panel::Renders)
            || self.profile.is_some()
            || self.server_view().is_some()
            || space.page != Page::Chat
            || space.threads.get(space.selected)?.entity_id() != target.selected
        {
            return None;
        }
        space
            .threads
            .iter()
            .any(|chat| chat.entity_id() == target.pane && chat.read(cx).id() == target.thread)
            .then_some(target)
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub(super) fn current_render_chat(&self, cx: &App) -> Option<Entity<Chat>> {
        let target = self.current_render_target(cx)?;
        self.spaces[self.active]
            .threads
            .iter()
            .find(|chat| chat.entity_id() == target.pane)
            .cloned()
    }

    pub(super) fn open_renders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Entering Settings moves focus out of the editor, including a split pane.
        self.renders.opening = self.render_target(window, cx);
        if self.panel == Some(Panel::Renders) && self.profile.is_none() {
            self.load_renders(window, cx);
        } else {
            self.open_panel(Panel::Renders, window, cx);
        }
    }

    pub(super) fn load_renders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let target = self
            .renders
            .opening
            .take()
            .or_else(|| self.render_target(window, cx));
        let filter = cx.new(|cx| InputState::new(window, cx).placeholder("Find a saved visual…"));
        cx.subscribe(&filter, |shell, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && shell.renders.filter.as_ref() == Some(&input)
            {
                shell.renders.visible = 0;
                shell.renders.remove = None;
                cx.notify();
            }
        })
        .detach();
        self.renders = Renders {
            target,
            filter: Some(filter),
            revision: self.renders.revision.wrapping_add(1),
            ..Default::default()
        };
        self.request_render(Operation::List, window, cx);
        cx.notify();
    }

    fn request_render(
        &mut self,
        operation: Operation,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.renders.request.is_some() {
            return;
        }
        let Some(target) = self.current_render_target(cx) else {
            return;
        };
        let thread = target.thread.clone();
        let action = match &operation {
            Operation::List => Action::List,
            Operation::Read(id, _) => Action::Read(id.clone()),
            Operation::Delete(id) if self.renders.remove.as_ref() == Some(id) => {
                Action::Delete(id.clone())
            }
            Operation::Delete(_) => return,
        };
        self.renders.notice = None;
        self.renders.remove = None;
        let Some(host) = self.host.share_address() else {
            self.renders.notice = Some(Err(
                "Waiting for the local Globe host. Refresh after it reconnects.".into(),
            ));
            cx.notify();
            return;
        };
        self.renders.revision = self.renders.revision.wrapping_add(1);
        let revision = self.renders.revision;
        let address = host.clone();
        self.renders.request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(
                    async move { answer(&operation, fetch(address, thread, action)?) },
                )
                .await;
            let _ = this.update_in(cx, |shell, window, cx| {
                let result = if shell.host.share_address().as_ref() == Some(&host) {
                    result
                } else {
                    Err("The local host changed. Refresh the list.".into())
                };
                shell.finish_render(revision, result, window, cx);
            });
        }));
        cx.notify();
    }

    fn finish_render(
        &mut self,
        revision: usize,
        result: Result<Answer, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.renders.revision != revision {
            return;
        }
        self.renders.request = None;
        let Some(target) = self.current_render_target(cx) else {
            return;
        };
        let thread = target.thread.clone();
        let pane = target.pane;
        if std::mem::take(&mut self.renders.dirty) {
            self.request_render(Operation::List, window, cx);
            return;
        }
        self.renders.notice = match result {
            Ok(Answer::Entries(entries)) => {
                if let Some(chat) = self.spaces[self.active]
                    .threads
                    .iter()
                    .find(|chat| chat.entity_id() == pane)
                {
                    let latest = entries.first().map(|entry| Latest {
                        id: entry.id.clone(),
                        title: entry.title.clone(),
                        count: entries.len(),
                    });
                    chat.update(cx, |chat, cx| chat.set_visuals(latest, cx));
                }
                self.renders.entries = Some(entries);
                None
            }
            Err(error) => Some(Err(error)),
            Ok(Answer::Document(_, _)) if self.overlaid() || !window.is_window_active() => {
                Some(Err("Return to the visual and try again.".into()))
            }
            Ok(Answer::Document(Intent::Copy, html)) => {
                cx.write_to_clipboard(ClipboardItem::new_string(html));
                Some(Ok("HTML copied."))
            }
            Ok(Answer::Document(Intent::Open(viewer), html)) => {
                #[cfg(any(target_os = "macos", target_os = "linux"))]
                {
                    self.render_html(thread, html, viewer, window, cx)
                        .err()
                        .map(Err)
                }
                #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                {
                    let _ = (thread, html, viewer);
                    Some(Err("Opening a visual requires Linux or macOS.".into()))
                }
            }
        };
        cx.notify();
    }
}

mod view;
