//! Window navigation keeps weak identities. Closing a project or signing out
//! must release its threads even when the Back menu still mentions them.
use super::{Chat, Page, Panel, Shell, server::ServerPlace};
use crate::{
    history::Visibility,
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use std::collections::VecDeque;

actions!(globe, [GoBack, GoForward, NextRecent, PreviousRecent]);

#[derive(Clone, PartialEq, Action)]
#[action(no_json)]
pub(super) struct ThreadSlot(pub(super) usize);

#[derive(Clone, PartialEq)]
enum Visit {
    Local {
        project: EntityId,
        chat: WeakEntity<Chat>,
        page: Page,
        settings: Option<Panel>,
    },
    Server(ServerPlace),
}

#[derive(Default)]
pub(super) struct Visits {
    current: Option<Visit>,
    past: VecDeque<Visit>,
    future: VecDeque<Visit>,
    recent: VecDeque<Visit>,
    selecting: Option<Selection>,
}

struct Selection {
    entries: Vec<(Visit, String)>,
    at: usize,
}

pub(super) enum Moved {
    Opened,
    Blocked,
    Gone,
}

impl Visits {
    fn record(&mut self, here: Visit) {
        if self.current.as_ref() == Some(&here) {
            return;
        }
        if matches!(
            &here,
            Visit::Local {
                page: Page::Chat,
                settings: None,
                ..
            } | Visit::Server(_)
        ) {
            self.recent.retain(|old| old != &here);
            self.recent.push_front(here.clone());
            self.recent.truncate(50);
        }
        if let Some(last) = self.current.replace(here) {
            self.past.push_front(last);
            self.past.truncate(100);
            self.future.clear();
        }
    }

    fn stack(&mut self, forward: bool) -> &mut VecDeque<Visit> {
        if forward {
            &mut self.future
        } else {
            &mut self.past
        }
    }
}

impl Shell {
    pub(super) fn record_visit(&mut self, cx: &App) {
        if self.editor.is_some()
            || self.welcome.is_some()
            || self.importing.is_some()
            || self.new_project.is_some()
        {
            return;
        }
        let next = if let Some(server) = self.server_view() {
            let Some(place) = ServerPlace::capture(&server, cx) else {
                return;
            };
            Visit::Server(place)
        } else {
            let Some(space) = self.spaces.get(self.active) else {
                return;
            };
            let Some(chat) = space.threads.get(space.selected) else {
                return;
            };
            if self.popped(chat) && self.panel.is_none() && space.page == Page::Chat {
                return;
            }
            Visit::Local {
                project: space.id(),
                chat: chat.downgrade(),
                page: space.page,
                settings: self.panel,
            }
        };
        self.visits.record(next);
    }

    pub(super) fn history_keys(root: Div, cx: &mut Context<Self>) -> Div {
        root.on_action(cx.listener(|this, _: &GoBack, w, cx| this.travel(false, w, cx)))
            .on_action(cx.listener(|this, _: &GoForward, w, cx| this.travel(true, w, cx)))
            .on_action(cx.listener(|this, _: &NextRecent, w, cx| this.recent_thread(false, w, cx)))
            .on_action(
                cx.listener(|this, _: &PreviousRecent, w, cx| this.recent_thread(true, w, cx)),
            )
            .on_modifiers_changed(cx.listener(|this, keys: &ModifiersChangedEvent, w, cx| {
                if !keys.modifiers.control && this.visits.selecting.is_some() {
                    this.finish_recent(true, w, cx);
                }
            }))
            .capture_key_down(cx.listener(|this, key: &KeyDownEvent, w, cx| {
                if this.visits.selecting.is_none() {
                    return;
                }
                let press = &key.keystroke;
                match press.key.as_str() {
                    "escape" => this.finish_recent(false, w, cx),
                    "enter" => this.finish_recent(true, w, cx),
                    _ if !press.modifiers.control => {
                        this.finish_recent(false, w, cx);
                        return;
                    }
                    "up" => this.recent_thread(true, w, cx),
                    "down" => this.recent_thread(false, w, cx),
                    _ if super::shortcuts::is(press, &PreviousRecent, cx) => {
                        this.recent_thread(true, w, cx)
                    }
                    _ if super::shortcuts::is(press, &NextRecent, cx) => {
                        this.recent_thread(false, w, cx)
                    }
                    "tab" => this.recent_thread(press.modifiers.shift, w, cx),
                    _ => {
                        this.finish_recent(false, w, cx);
                        return;
                    }
                }
                w.prevent_default();
                cx.stop_propagation();
            }))
    }

    pub(super) fn travel(&mut self, forward: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.question.is_some()
            || self.welcome.is_some()
            || self.overlaid()
            || self.new_project.is_some()
            || self.importing.is_some()
        {
            return;
        }
        self.record_visit(cx);
        while let Some(target) = self.visits.stack(forward).pop_front() {
            match self.return_to(&target, w, cx) {
                Moved::Gone => continue,
                Moved::Blocked => self.visits.stack(forward).push_front(target),
                Moved::Opened => {
                    let old = self.visits.current.take();
                    self.record_visit(cx);
                    if let Some(old) = old {
                        self.visits.stack(!forward).push_front(old);
                    }
                    cx.notify();
                }
            }
            break;
        }
    }

    fn return_to(&mut self, target: &Visit, w: &mut Window, cx: &mut Context<Self>) -> Moved {
        let Visit::Local {
            project,
            chat,
            page,
            settings,
        } = target
        else {
            let Visit::Server(server) = target else {
                unreachable!()
            };
            return self.return_to_server(server, w, cx);
        };
        let Some(index) = self.find(*project) else {
            return Moved::Gone;
        };
        let Some(chat) = chat.upgrade() else {
            return Moved::Gone;
        };
        if !self.spaces[index].threads.contains(&chat)
            || chat.read(cx).summary().visibility == Visibility::Archived
            || self.popped(&chat)
            || (matches!(page, Page::Board(_)) && !self.has_board(index))
        {
            return Moved::Gone;
        }
        if self.server_view().is_some() {
            self.switch_environment(w, cx);
            if self.server_view().is_some() {
                return Moved::Blocked;
            }
        }
        if self.panel.is_some() {
            self.close_settings(w, cx);
        }
        self.leave_overlays(cx);
        if *page == Page::Chat {
            self.open_thread(&chat, w, cx);
        } else {
            self.change_project(index, cx);
            if let Page::Board(spot) = page {
                self.show_talk(*spot, w, cx);
            } else {
                self.show(*page, w, cx);
            }
        }
        if let Some(panel) = settings {
            self.open_panel(*panel, w, cx);
        }
        Moved::Opened
    }
}

impl Shell {
    fn recent_label(&self, visit: &Visit, cx: &App) -> Option<String> {
        match visit {
            Visit::Local { project, chat, .. } => {
                let chat = chat.upgrade()?;
                let space = &self.spaces[self.find(*project)?];
                if !space.threads.contains(&chat) || self.popped(&chat) {
                    return None;
                }
                let summary = chat.read(cx).summary();
                summary.open().then(|| summary.title.into_owned())
            }
            Visit::Server(place) => self.server_visit_label(place, cx),
        }
    }

    fn recent_thread(&mut self, backwards: bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.question.is_some()
            || self.overlaid()
            || self.welcome.is_some()
            || self.importing.is_some()
            || self.new_project.is_some()
        {
            return;
        }
        if let Some(s) = &mut self.visits.selecting {
            let count = s.entries.len();
            s.at = (s.at + if backwards { count - 1 } else { 1 }) % count;
        } else {
            self.record_visit(cx);
            let mut entries: Vec<_> = self
                .visits
                .recent
                .iter()
                .filter_map(|v| self.recent_label(v, cx).map(|label| (v.clone(), label)))
                .collect();
            let visited = entries.len();
            for chat in self.inbox_threads(cx) {
                if entries.len() == 50 {
                    break;
                }
                if entries.iter().any(|(v, _)| matches!(v, Visit::Local { chat: old, .. } if old.entity_id()==chat.entity_id())) {
                    continue;
                }
                let Some(space) = self.spaces.iter().find(|s| s.threads.contains(&chat)) else {
                    continue;
                };
                let visit = Visit::Local {
                    project: space.id(),
                    chat: chat.downgrade(),
                    page: Page::Chat,
                    settings: None,
                };
                if let Some(label) = self.recent_label(&visit, cx) {
                    entries.push((visit, label));
                }
            }
            let Some((first, _)) = entries.first() else {
                return;
            };
            let at = if self.visits.current.as_ref() != Some(first) {
                0
            } else if entries.len() == 1 {
                return;
            } else if !backwards {
                1
            } else if visited >= 2 {
                visited - 1
            } else {
                entries.len() - 1
            };
            self.visits.selecting = Some(Selection { entries, at });
        }
        if !w.modifiers().control {
            self.finish_recent(true, w, cx);
        }
        cx.notify();
    }

    pub(super) fn finish_recent(&mut self, commit: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.visits.selecting.take() else {
            return;
        };
        let target = &s.entries[s.at].0;
        if commit
            && self.visits.current.as_ref() != Some(target)
            && self.recent_label(target, cx).is_some()
            && self.question.is_none()
            && self.welcome.is_none()
            && !self.overlaid()
        {
            self.return_to(target, w, cx);
            self.record_visit(cx);
        }
        cx.notify();
    }

    pub(super) fn recent_overlay(&self, cx: &mut Context<Self>) -> Option<Div> {
        let s = self.visits.selecting.as_ref()?;
        let start =
            s.at.saturating_sub(4)
                .min(s.entries.len().saturating_sub(9));
        let rows = s
            .entries
            .iter()
            .enumerate()
            .skip(start)
            .take(9)
            .map(|(i, (_, label))| {
                button(("recent-thread", i), label.clone())
                    .selected(s.at == i)
                    .acts_on(Fixed)
                    .on_click(cx.listener(move |this, _, w, cx| {
                        if let Some(s) = &mut this.visits.selecting
                            && i < s.entries.len()
                        {
                            s.at = i;
                            this.finish_recent(true, w, cx);
                        }
                    }))
            });
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(div().absolute().inset_0().occlude().on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, w, cx| this.finish_recent(false, w, cx)),
                ))
                .child(
                    div()
                        .occlude()
                        .rounded_lg()
                        .bg(ui::CARD)
                        .border_1()
                        .border_color(ui::BORDER)
                        .w(px(408.))
                        .max_w(relative(0.9))
                        .max_h(relative(0.9))
                        .shadow_lg()
                        .p_2()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().px_2().py_1().text_color(ui::MUTED).child(format!(
                            "Recent threads  ·  {} of {}",
                            s.at + 1,
                            s.entries.len()
                        )))
                        .children(rows),
                ),
        )
    }
}
