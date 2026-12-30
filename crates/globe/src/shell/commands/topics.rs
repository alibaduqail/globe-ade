use super::{Chat, Commands, Destination, Entry, Palette, Shell, ThreadGroup, View};
use crate::{
    chat::organization::ChooseTopic,
    history::{Visibility, millis},
    press::Fixed,
    ui::{self, button},
};
use globe_core::readable::visible;
use globe_engine::thread::{Action, Done, Refusal, TopicSnooze};
use gpui::{prelude::*, *};
use gpui_component::input::{Enter, Escape, Input, InputState};
use std::{collections::HashSet, rc::Rc, time::SystemTime};

pub(super) struct Selection {
    group_id: String,
    members: Rc<[Entity<Chat>]>,
    when: When,
}

#[derive(Clone, Copy)]
enum When {
    Snooze(Option<u64>),
    Wake,
}

pub(super) struct NewTopic {
    pub(super) name: Entity<InputState>,
    problem: Option<&'static str>,
}

impl Shell {
    pub(in crate::shell) fn choose_topic(
        &mut self,
        chat: &Entity<Chat>,
        _: &ChooseTopic,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.engine.thread_groups_enabled() || self.overlaid() || !self.contains_chat(chat) {
            return;
        }
        let summary = chat.read(cx).summary();
        let current = summary.group;
        let mut choices = Vec::new();
        let mut seen = HashSet::new();
        for space in &self.spaces {
            let project = space.project.name();
            for thread in &space.threads {
                thread.read(cx).with_summary(|summary| {
                    let Some(group) = summary.group.as_deref() else {
                        return;
                    };
                    if summary.visibility == Visibility::Archived || group.validate().is_err() {
                        return;
                    }
                    if let Some(current) = &current {
                        if group.id == current.id {
                            choices.push((
                                Entry {
                                    title: summary.title.to_string(),
                                    detail: format!("{project} · #{}", visible(&group.name)),
                                },
                                Destination::Thread(thread.clone()),
                            ));
                        }
                    } else if seen.insert(group.id.clone()) {
                        choices.push((
                            Entry {
                                title: visible(&group.name).into_owned(),
                                detail: format!("{project} · {}", summary.title),
                            },
                            Destination::JoinTopic(thread.clone(), Box::new(group.clone())),
                        ));
                    }
                });
            }
        }
        choices.sort_by_cached_key(|(entry, _)| entry.title.to_lowercase());
        let scope = if let Some(group) = current {
            choices.extend(self.topic_actions(&group, summary.visibility, cx));
            "Find a thread in this topic"
        } else {
            if choices.is_empty() {
                return self.name_topic(chat.clone(), window, cx);
            }
            choices.insert(
                0,
                (
                    Entry {
                        title: "Create topic…".into(),
                        detail: String::new(),
                    },
                    Destination::NewTopic,
                ),
            );
            "Choose a topic"
        };
        let (items, actions) = choices.into_iter().unzip();
        let view = cx.new(|cx| Palette::new(items, None, Some(scope), window, cx));
        self.present_commands(chat.clone(), view, actions, window, cx);
    }

    pub(super) fn topic_actions(
        &self,
        group: &ThreadGroup,
        visibility: Visibility,
        cx: &App,
    ) -> Vec<(Entry, Destination)> {
        let section = if visibility.snoozed() {
            TopicSnooze::Wake
        } else {
            TopicSnooze::Snooze { until_ms: None }
        };
        let members: Rc<[_]> = self
            .spaces
            .iter()
            .flat_map(|space| &space.threads)
            .filter(|chat| {
                chat.read(cx).with_summary(|s| {
                    s.group.as_ref().is_some_and(|g| g.id == group.id) && section.targets(&s)
                })
            })
            .cloned()
            .collect();
        let name = visible(&group.name);
        let detail = match members.len() {
            1 => format!("#{name} · 1 thread"),
            n => format!("#{name} · {n} threads"),
        };
        let mut actions = Vec::new();
        let mut add = |title: &str, when| {
            actions.push((
                Entry {
                    title: title.into(),
                    detail: detail.clone(),
                },
                Destination::SnoozeTopic(Selection {
                    group_id: group.id.clone(),
                    members: members.clone(),
                    when,
                }),
            ));
        };
        if section == TopicSnooze::Wake {
            add("Wake topic", When::Wake);
        } else {
            add("Snooze topic for 1 hour", When::Snooze(Some(1)));
            add("Snooze topic for 24 hours", When::Snooze(Some(24)));
            add("Snooze topic indefinitely", When::Snooze(None));
            actions.push((
                Entry {
                    title: "Leave topic".into(),
                    detail: name.into_owned(),
                },
                Destination::LeaveTopic(Box::new(group.clone())),
            ));
        }
        actions
    }

    pub(super) fn snooze_topic(
        &self,
        chat: &Entity<Chat>,
        selection: &Selection,
        cx: &mut Context<Self>,
    ) {
        if !self.engine.thread_groups_enabled() || !self.contains_chat(chat) {
            return;
        }
        let change = match selection.when {
            When::Wake => TopicSnooze::Wake,
            When::Snooze(hours) => TopicSnooze::Snooze {
                until_ms: hours.map(|h| millis(SystemTime::now()).saturating_add(h * 3_600_000)),
            },
        };
        let members = &selection.members;
        let Some(anchor) = self.engine.thread(chat.read(cx).id()) else {
            return;
        };
        let action = Action::TopicSnooze {
            group_id: selection.group_id.clone(),
            members: members.iter().map(|c| c.read(cx).id().to_owned()).collect(),
            change,
        };
        match anchor.desk(action) {
            Ok(Done::Yes) => {}
            result => {
                let reason = match result {
                    Err(Refusal::Failed(why)) => why,
                    Err(Refusal::Busy) => {
                        "A thread in this topic is busy or needs your attention.".into()
                    }
                    _ => "The topic changed. Open it again to review its threads.".into(),
                };
                return chat.update(cx, |chat, cx| chat.stash_note(reason, cx));
            }
        }
        for member in members.iter() {
            member.update(cx, |chat, cx| chat.follow_topic_change(cx));
        }
    }

    pub(super) fn name_topic(
        &mut self,
        chat: Entity<Chat>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = w.focused(cx);
        let name = cx.new(|cx| InputState::new(w, cx).placeholder("Topic name"));
        name.focus_handle(cx).focus(w, cx);
        self.commands = Some(Commands {
            view: View::NewTopic(NewTopic {
                name,
                problem: None,
            }),
            chat,
            previous,
        });
        self.swipe = Default::default();
        cx.notify();
    }

    fn create_topic(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(Commands {
            view: View::NewTopic(form),
            chat,
            ..
        }) = &mut self.commands
        else {
            return;
        };
        let group = ThreadGroup {
            id: uuid::Uuid::new_v4().to_string(),
            name: form.name.read(cx).value().trim().to_owned(),
            icon: None,
        };
        if group.validate().is_err() {
            form.problem = Some("Enter a single-line topic name of up to 80 characters.");
            form.name.focus_handle(cx).focus(w, cx);
            cx.notify();
            return;
        }
        let chat = chat.clone();
        self.close_commands(w, cx);
        if self.contains_chat(&chat) {
            chat.update(cx, |chat, cx| chat.set_topic(None, Some(group), cx));
        }
    }

    pub(super) fn join_topic(
        &self,
        chat: &Entity<Chat>,
        source: &Entity<Chat>,
        group: &ThreadGroup,
        cx: &mut Context<Self>,
    ) {
        if !self.contains_chat(chat) {
            return;
        }
        if !self.contains_chat(source)
            || !source.read(cx).with_summary(|s| {
                s.visibility != Visibility::Archived && s.group.as_deref() == Some(group)
            })
        {
            chat.update(cx, |chat, cx| {
                chat.stash_note("That topic changed. Choose a topic again.", cx)
            });
            return;
        }
        chat.update(cx, |chat, cx| chat.set_topic(None, Some(group.clone()), cx));
    }
}

impl NewTopic {
    pub(super) fn render(&self, chat: &Entity<Chat>, cx: &Context<Shell>) -> Div {
        let title = format!("Create topic for “{}”", chat.read(cx).summary().title);
        div()
            .w(px(420.))
            .max_w_full()
            .rounded(px(14.))
            .border_1()
            .border_color(ui::BORDER)
            .bg(ui::FLOATING)
            .text_color(ui::STRONG)
            .text_size(ui::pt(14.))
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .capture_action(cx.listener(|shell, _: &Escape, w, cx| {
                cx.stop_propagation();
                shell.close_commands(w, cx);
            }))
            .capture_action(cx.listener(|shell, _: &Enter, w, cx| {
                cx.stop_propagation();
                shell.create_topic(w, cx);
            }))
            .child(
                ui::said("topic-title", Role::Heading, &title)
                    .truncate()
                    .child(title),
            )
            .child(Input::new(&self.name).aria_label("Topic name").w_full())
            .when_some(self.problem, |form, why| {
                form.child(
                    ui::said("topic-problem", Role::Alert, why)
                        .text_color(ui::DANGER)
                        .child(why),
                )
            })
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button("cancel-topic", "Cancel")
                            .quiet()
                            .acts_on(Fixed)
                            .on_click(cx.listener(|shell, _, w, cx| shell.close_commands(w, cx))),
                    )
                    .child(
                        button("create-topic", "Create topic")
                            .main()
                            .acts_on((chat.entity_id(), self.name.entity_id()))
                            .on_click(cx.listener(|shell, _, w, cx| shell.create_topic(w, cx))),
                    ),
            )
    }
}
