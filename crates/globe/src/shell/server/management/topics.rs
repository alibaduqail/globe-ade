use super::{Server, View};
use crate::ui::{self, button};
use globe_core::{readable::visible, thread_group::ThreadGroup};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use std::{collections::HashSet, sync::Arc};
use t3_client::{ThreadChange, ThreadSummary};

impl Server {
    pub(super) fn can_change_topic(&self, row: &ThreadSummary) -> bool {
        self.config.as_ref().is_some_and(|c| c.threads.grouping)
            && !self.choosing_server
            && !self.confirming_disconnect
            && row.placement.archived_at.is_none()
    }

    pub(super) fn topic_field(
        &self,
        row: &ThreadSummary,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<InputState>> {
        if !self.can_change_topic(row) || row.placement.group.is_some() {
            return None;
        }
        let field = cx.new(|cx| InputState::new(w, cx).placeholder("New topic name"));
        cx.subscribe(&field, |s, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                s.create_topic(input.entity_id(), cx);
            }
        })
        .detach();
        Some(field)
    }

    fn create_topic(&mut self, field: EntityId, cx: &mut Context<Self>) {
        let View::Actions {
            row,
            topic: Some(input),
            confirming: false,
            ..
        } = &self.management
        else {
            return;
        };
        if input.entity_id() != field {
            return;
        }
        let group = ThreadGroup {
            id: uuid::Uuid::new_v4().to_string(),
            name: input.read(cx).value().trim().to_owned(),
            icon: None,
        };
        if group.validate().is_err() {
            self.problem = Some("Enter a single-line topic name of up to 80 characters.".into());
            cx.notify();
            return;
        }
        self.manage(row.clone(), ThreadChange::SetGroup(Some(group)), cx);
    }

    fn topic_sources(&self) -> impl Iterator<Item = (&ThreadGroup, &str)> {
        let mut seen = HashSet::new();
        self.shell
            .iter()
            .flat_map(|shell| &shell.threads)
            .filter(|thread| thread.placement.archived_at.is_none())
            .filter_map(move |thread| {
                let group = thread.placement.group.as_ref()?;
                (group.validate().is_ok() && seen.insert(&group.id))
                    .then_some((group, thread.title.as_str()))
            })
    }

    fn join_topic(
        &mut self,
        row: &Arc<ThreadSummary>,
        group: &ThreadGroup,
        cx: &mut Context<Self>,
    ) {
        if !self.topic_sources().any(|(current, _)| current == group) {
            self.problem = Some(t3_client::Error::StaleSelection.to_string());
            cx.notify();
            return;
        }
        self.manage(row.clone(), ThreadChange::SetGroup(Some(group.clone())), cx);
    }

    pub(super) fn topic_controls(
        &self,
        row: &Arc<ThreadSummary>,
        field: Option<&Entity<InputState>>,
        cx: &Context<Self>,
    ) -> Div {
        let waiting = self.pending.is_some();
        let line = div().flex().flex_shrink_0().items_center().gap(px(8.));
        if let Some(group) = &row.placement.group {
            let thread = row.clone();
            let name = visible(&group.name);
            return line
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .child(format!("Topic · {name}")),
                )
                .child(
                    button("remote-leave-topic", "Leave topic")
                        .name(format!("Leave topic {name}"))
                        .tip(format!("Leave topic {name}"))
                        .when(waiting, |b| b.off("Waiting for the server"))
                        .acts_on((row.id.clone(), group.id.clone()))
                        .on_click(cx.listener(move |s, _, _, cx| {
                            s.manage(thread.clone(), ThreadChange::SetGroup(None), cx)
                        })),
                );
        }
        let Some(field) = field else { return div() };
        let create = line
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .debug_selector(|| "remote-topic-name".into())
                    .child(Input::new(field).aria_label("Topic name").w_full()),
            )
            .child(
                button("remote-create-topic", "Create topic")
                    .when(waiting, |b| b.off("Waiting for the server"))
                    .acts_on(field.entity_id())
                    .on_click(cx.listener(|s, id, _, cx| s.create_topic(*id, cx))),
            );
        let mut topics: Vec<_> = self
            .topic_sources()
            .map(|(group, member)| (group.clone(), member.to_owned()))
            .collect();
        if topics.is_empty() {
            return create;
        }
        topics.sort_unstable_by(|a, b| a.0.name.cmp(&b.0.name).then_with(|| a.0.id.cmp(&b.0.id)));
        let server = cx.weak_entity();
        let thread = row.clone();
        let field_id = field.entity_id();
        let height = px(36. * topics.len().min(4) as f32);
        let choices = uniform_list("remote-topics", topics.len(), move |range, _, _| {
            range
                .filter_map(|i| {
                    let (group, member) = topics.get(i)?;
                    let name = visible(&group.name);
                    let member = visible(member);
                    let label = format!("Join topic {name} · {member}");
                    let key = serde_json::to_string(group).ok()?;
                    let server = server.clone();
                    let thread = thread.clone();
                    let target = group.clone();
                    Some(
                        div().h(px(36.)).flex().items_center().child(
                            button(("remote-join-topic", i), label.clone())
                                .quiet()
                                .w_full()
                                .gap(px(8.))
                                .tip(label)
                                .child(
                                    div()
                                        .max_w(relative(0.55))
                                        .truncate()
                                        .child(name.into_owned()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(ui::MUTED)
                                        .child(member.into_owned()),
                                )
                                .child(div().text_color(ui::ACCENT).child("Join"))
                                .when(waiting, |b| b.off("Waiting for the server"))
                                .acts_on((field_id, key))
                                .on_click(move |_, _, cx| {
                                    let _ = server
                                        .update(cx, |s, cx| s.join_topic(&thread, &target, cx));
                                }),
                        ),
                    )
                })
                .collect()
        })
        .w_full()
        .h(height);
        div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap(px(6.))
            .child(create)
            .child(choices)
    }
}
