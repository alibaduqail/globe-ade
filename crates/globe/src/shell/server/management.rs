//! A command is tied to the exact row shown when its controls opened.
use super::{Pending, Server, Target};
use crate::{
    press::Fixed,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::sync::Arc;
use t3_client::{Command, Error, Shell, ThreadChange, ThreadSummary};

mod topics;

#[derive(Default)]
pub(super) enum View {
    #[default]
    Closed,
    Actions {
        row: Arc<ThreadSummary>,
        title: Entity<InputState>,
        topic: Option<Entity<InputState>>,
        confirming: bool,
    },
    Archive(Option<Result<Shell, Error>>),
    Issues(Box<super::issues::Browser>),
}

impl View {
    pub(super) fn active(&self) -> bool {
        !matches!(self, Self::Closed)
    }

    pub(super) fn loaded(&mut self, result: Result<Shell, Error>) {
        if let Self::Archive(state) = self {
            *state = Some(result);
        }
    }
}

impl Server {
    pub(super) fn can_manage(&self) -> bool {
        self.can_operate()
            && self.detail.is_some()
            && self
                .config
                .as_ref()
                .is_some_and(|c| c.threads != Default::default())
    }

    pub(super) fn can_read_archive(&self) -> bool {
        self.link.is_some()
            && !self.reconnecting
            && self.config.as_ref().is_some_and(|c| c.threads.archive)
    }

    pub(super) fn open_archive(&mut self, cx: &mut Context<Self>) {
        if !self.can_read_archive() || !self.send(Command::ReadArchive) {
            cx.notify();
            return;
        }
        self.detach_terminal();
        self.clear_diff_find();
        self.management = View::Archive(None);
        cx.notify();
    }

    pub(super) fn open_actions(&mut self, id: &str, w: &mut Window, cx: &mut Context<Self>) {
        if !self.can_manage() || self.pending.is_some() {
            return;
        }
        let Some(row) = self.summary().filter(|t| t.id == id).cloned().map(Arc::new) else {
            return;
        };
        let title = cx.new(|cx| InputState::new(w, cx).default_value(row.title.clone()));
        cx.subscribe(&title, |s, field, event: &InputEvent, cx| {
            if let View::Actions {
                title,
                row,
                confirming: false,
                ..
            } = &s.management
                && title.entity_id() == field.entity_id()
                && matches!(event, InputEvent::PressEnter { shift: false, .. })
            {
                s.manage(
                    row.clone(),
                    ThreadChange::Rename(title.read(cx).value().trim().into()),
                    cx,
                );
            }
        })
        .detach();
        self.detach_terminal();
        self.clear_diff_find();
        let topic = self.topic_field(&row, w, cx);
        if self.config.as_ref().is_some_and(|c| c.threads.rename) {
            title.focus_handle(cx).focus(w, cx);
        } else if let Some(field) = &topic {
            field.focus_handle(cx).focus(w, cx);
        }
        self.management = View::Actions {
            row,
            title,
            topic,
            confirming: false,
        };
        cx.notify();
    }

    fn manage(&mut self, row: Arc<ThreadSummary>, change: ThreadChange, cx: &mut Context<Self>) {
        if self.pending.is_some() || self.background || !self.can_operate() {
            return;
        }
        let current = match (&self.management, &change) {
            (View::Archive(Some(Ok(shell))), ThreadChange::Unarchive) => {
                self.can_read_archive()
                    && shell.threads.iter().any(|item| Arc::ptr_eq(item, &row))
                    && !self
                        .shell
                        .as_ref()
                        .is_some_and(|live| live.threads.iter().any(|t| t.id == row.id))
            }
            (
                View::Actions {
                    row: shown,
                    confirming,
                    ..
                },
                _,
            ) => {
                self.can_manage()
                    && Arc::ptr_eq(shown, &row)
                    && self.summary() == Some(&*row)
                    && *confirming == matches!(change, ThreadChange::Archive)
                    && match &change {
                        ThreadChange::SnoozeTopic { members, .. } => {
                            self.can_change_topic(&row)
                                && self
                                    .config
                                    .as_ref()
                                    .is_some_and(|c| c.threads.topic_snooze && c.threads.snooze)
                                && self
                                    .shell
                                    .as_ref()
                                    .and_then(|shell| shell.topic_snooze_members(&row))
                                    .as_ref()
                                    == Some(members)
                        }
                        ThreadChange::SetGroup(next) => {
                            self.can_change_topic(&row)
                                && row.placement.group.is_some() != next.is_some()
                        }
                        _ => true,
                    }
            }
            _ => false,
        };
        if !current {
            self.problem = Some(Error::StaleSelection.to_string());
        } else if matches!(&change,ThreadChange::Rename(text) if text.is_empty() || *text==row.title)
        {
            self.problem = Some("Enter a different thread title.".into());
        } else if self.send(Command::Manage {
            thread: row.clone(),
            change: change.clone(),
        }) {
            self.pending = Some(Pending::Manage(row.id.clone(), change));
        }
        cx.notify();
    }

    pub(super) fn managed(
        &mut self,
        id: String,
        change: ThreadChange,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(change, ThreadChange::Unarchive) {
            if matches!(self.management, View::Archive(_)) {
                self.management = View::Closed;
                self.select(Target::Thread(id), w, cx);
            }
            return;
        }
        if !matches!(&self.selected,Some(Target::Thread(current)) if current==&id) {
            return;
        }
        self.management = View::Closed;
        if change == ThreadChange::Archive {
            if let Some(next) = self.filtered.iter().find(|t| t.id != id) {
                self.select(Target::Thread(next.id.clone()), w, cx);
                return;
            }
            self.detach_terminal();
            self.remember(cx);
            if !self.background {
                self.send(Command::Close);
            }
            self.selected = None;
            self.detail = None;
            self.detail_error = None;
            self.panel = Default::default();
            self.form = None;
            self.images.clear();
            self.preparing = None;
            self.draft.update(cx, |d, cx| d.set_value("", w, cx));
            self.choosing_project = self.can_operate();
        }
        self.focus(w, cx);
    }

    pub(super) fn close_management(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.management = View::Closed;
        self.focus(w, cx);
        cx.notify();
    }

    pub(super) fn management_view(&self, cx: &Context<Self>) -> Option<Div> {
        match &self.management {
            View::Closed => None,
            View::Issues(browser) => Some(browser.view(cx)),
            View::Actions {
                row,
                title,
                topic,
                confirming,
            } => Some(self.actions_view(row, title, topic.as_ref(), *confirming, cx)),
            View::Archive(state) => Some(self.archived_view(state.as_ref(), cx)),
        }
    }

    fn actions_view(
        &self,
        row: &Arc<ThreadSummary>,
        title: &Entity<InputState>,
        topic: Option<&Entity<InputState>>,
        confirming: bool,
        cx: &Context<Self>,
    ) -> Div {
        let features = self.config.as_ref().map(|c| c.threads).unwrap_or_default();
        let waiting = self.pending.is_some();
        let mut body = div()
            .id("remote-thread-controls")
            .max_h(relative(1.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .w_full()
            .max_w(px(500.))
            .gap(px(14.))
            .child(
                div()
                    .text_size(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate()
                    .child(row.title.clone()),
            );
        if !self.can_manage() || self.summary() != Some(row) {
            body =
                body.child("This thread changed. Reopen the controls to see the latest version.");
        } else if confirming {
            let thread = row.clone();
            body = body
                .child("Archive this thread? You can restore it from Archived.")
                .child(
                    button("remote-archive-confirm", "Archive thread")
                        .main()
                        .when(waiting, |b| b.off("Waiting for the server"))
                        .acts_on(row.id.clone())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.manage(thread.clone(), ThreadChange::Archive, cx)
                        })),
                );
        } else {
            let wake_only = features.topic_snooze && row.placement.snoozed_until.is_some();
            if features.rename && !wake_only {
                let thread = row.clone();
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(title).aria_label("Thread title").w_full()),
                        )
                        .child(
                            button("remote-rename", "Rename")
                                .main()
                                .when(waiting, |b| b.off("Waiting for the server"))
                                .acts_on(title.entity_id())
                                .on_click(cx.listener(move |s, _, _, cx| {
                                    if let View::Actions { title, .. } = &s.management {
                                        s.manage(
                                            thread.clone(),
                                            ThreadChange::Rename(
                                                title.read(cx).value().trim().into(),
                                            ),
                                            cx,
                                        );
                                    }
                                })),
                        ),
                );
            }
            let mut actions = Vec::new();
            if features.pinning && !wake_only {
                actions.push(if row.placement.pinned_at.is_some() {
                    ("Unpin", ThreadChange::Unpin)
                } else {
                    ("Pin", ThreadChange::Pin)
                });
            }
            if features.settlement && !wake_only {
                if row.placement.settled_override.as_deref() == Some("settled") {
                    actions.push(("Reopen", ThreadChange::Unsettle));
                } else if row.active_run_id.is_none() {
                    actions.push(("Settle", ThreadChange::Settle));
                }
            }
            if features.snooze {
                if row.placement.snoozed_until.is_some() {
                    actions.push(("Wake up", ThreadChange::Unsnooze));
                } else {
                    let until = jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1);
                    actions.push((
                        "Snooze for 1 hour",
                        ThreadChange::Snooze(format!("{until:.3}")),
                    ));
                }
            }
            let mut controls = div().flex().flex_wrap().gap(px(8.));
            if features.topic_snooze
                && features.snooze
                && self.can_change_topic(row)
                && let Some(members) = self
                    .shell
                    .as_ref()
                    .and_then(|shell| shell.topic_snooze_members(row))
            {
                let label = if wake_only {
                    format!("Wake topic ({})", members.len())
                } else {
                    format!("Snooze topic for 1 hour ({})", members.len())
                };
                let thread = row.clone();
                controls = controls.child(
                    button("remote-snooze-topic", label)
                        .when(waiting, |b| b.off("Waiting for the server"))
                        .acts_on((
                            (row.id.clone(), if wake_only { "wake" } else { "snooze" }),
                            members.clone(),
                        ))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let until = (!wake_only).then(|| {
                                let at =
                                    jiff::Timestamp::now() + jiff::SignedDuration::from_hours(1);
                                format!("{at:.3}")
                            });
                            s.manage(
                                thread.clone(),
                                ThreadChange::SnoozeTopic {
                                    members: members.clone(),
                                    until,
                                },
                                cx,
                            );
                        })),
                );
            }
            if features.portable_copy && row.active_run_id.is_none() && !wake_only {
                let thread = row.clone();
                controls = controls.child(
                    button("remote-copy", "Copy to another project…")
                        .when(waiting, |b| b.off("Waiting for the server"))
                        .acts_on(row.id.clone())
                        .on_click(cx.listener(move |s, _, w, cx| {
                            if s.can_manage() && s.summary() == Some(thread.as_ref()) {
                                s.close_management(w, cx);
                                cx.emit(super::environments::Navigate::ReviewCopy(thread.clone()));
                            }
                        })),
                );
            }
            for (i, (label, change)) in actions.into_iter().enumerate() {
                let thread = row.clone();
                controls = controls.child(
                    button(("remote-organize", i), label)
                        .when(waiting, |b| b.off("Waiting for the server"))
                        .acts_on((row.id.clone(), label))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.manage(thread.clone(), change.clone(), cx)
                        })),
                );
            }
            if features.visits && !wake_only {
                let thread = row.clone();
                controls = controls.child(
                    button("remote-mark-read", "Mark read")
                        .when(waiting, |b| b.off("Waiting for the server"))
                        .acts_on(row.id.clone())
                        .on_click(cx.listener(move |s, _, _, cx| {
                            let at = format!("{:.3}", jiff::Timestamp::now());
                            s.manage(thread.clone(), ThreadChange::Visit(at), cx);
                        })),
                );
            }
            if features.archive {
                controls = controls.child(
                    button("remote-archive", "Archive")
                        .when(waiting, |b| b.off("Waiting for the server"))
                        .when(row.active_run_id.is_some(), |b| {
                            b.off("Wait for the run to finish")
                        })
                        .acts_on(row.id.clone())
                        .on_click(cx.listener(|s, id, _, cx| {
                            if let View::Actions {
                                row, confirming, ..
                            } = &mut s.management
                                && &row.id == id
                            {
                                *confirming = true;
                                cx.notify();
                            }
                        })),
                );
            }
            body = body.child(controls);
            if !wake_only && self.can_change_topic(row) {
                body = body.child(self.topic_controls(row, topic, cx));
            }
        }
        body = body.child(
            button("remote-thread-cancel", "Cancel")
                .quiet()
                .acts_on(Fixed)
                .on_click(cx.listener(|s, _, w, cx| s.close_management(w, cx))),
        );
        div()
            .flex()
            .justify_center()
            .items_center()
            .flex_1()
            .min_h_0()
            .p(px(20.))
            .child(body)
    }

    fn archived_view(&self, state: Option<&Result<Shell, Error>>, cx: &Context<Self>) -> Div {
        let mut body = div()
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(20.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Archived threads"),
                    )
                    .child(
                        button("remote-archive-refresh", "Refresh")
                            .small()
                            .when(state.is_none() || self.pending.is_some(), |b| {
                                b.off("Waiting for the server")
                            })
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, _, cx| s.open_archive(cx))),
                    )
                    .child(
                        button("remote-archive-close", "Done")
                            .small()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|s, _, w, cx| s.close_management(w, cx))),
                    ),
            );
        let archive = match state {
            None => return body.child("Loading archived threads…"),
            Some(Err(error)) => return body.child(error.to_string()),
            Some(Ok(shell)) => shell,
        };
        if archive.threads.is_empty() {
            return body.child("No archived threads.");
        }
        let server = cx.entity();
        body = body.child(
            uniform_list(
                "remote-archived-threads",
                archive.threads.len(),
                move |range, _, cx| {
                    let view = server.read(cx);
                    let View::Archive(Some(Ok(archive))) = &view.management else {
                        return vec![];
                    };
                    range
                        .filter_map(|index| {
                            let row = archive.threads.get(index)?.clone();
                            let project = archive
                                .projects
                                .iter()
                                .find(|p| p.id == row.project_id)
                                .map_or("Project", |p| &p.title);
                            let mut line = div()
                                .h(px(60.))
                                .flex()
                                .gap(px(8.))
                                .items_center()
                                .border_b_1()
                                .border_color(ui::BORDER)
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .child(div().truncate().child(row.title.clone()))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.))
                                                .text_color(ui::MUTED)
                                                .child(match view.topic(&row) {
                                                    Some(name) => format!(
                                                        "{project} · #{}",
                                                        globe_core::readable::visible(name)
                                                    ),
                                                    None => project.to_owned(),
                                                }),
                                        ),
                                );
                            if view.can_operate() {
                                let weak = server.downgrade();
                                line = line.child(
                                    button(("remote-restore", index), "Restore")
                                        .small()
                                        .when(view.pending.is_some(), |b| {
                                            b.off("Waiting for the server")
                                        })
                                        .acts_on(row.id.clone())
                                        .on_click(move |_, _, cx| {
                                            let _ = weak.update(cx, |s, cx| {
                                                s.manage(row.clone(), ThreadChange::Unarchive, cx)
                                            });
                                        }),
                                );
                            }
                            Some(line)
                        })
                        .collect()
                },
            )
            .flex_1()
            .min_h_0()
            .w_full(),
        );
        body
    }
}
