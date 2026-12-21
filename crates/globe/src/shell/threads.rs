use super::{Page, Shell};
use crate::{
    chat::{Changed, Chat},
    history::Record,
};
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn chat(
        &self,
        record: Record,
        default: &crate::models::Model,
        environment: Entity<crate::environment::Environment>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Chat> {
        let archive = self.worker.as_ref().map(|w| w.archive.clone());
        let chat = cx.new(|cx| {
            Chat::with_default(record, archive, default.clone(), environment, window, cx)
        });
        let id = chat.entity_id();
        let focus = chat.read(cx).pane_focus.clone();
        cx.on_focus_in(&focus, window, move |shell, _, cx| {
            let space = &mut shell.spaces[shell.active];
            if space.page != Page::Chat || space.threads[space.selected].entity_id() == id {
                return;
            }
            if let Some(index) = space
                .panes(cx)
                .into_iter()
                .find(|i| space.threads[*i].entity_id() == id)
            {
                space.selected = index;
                space.project.last_thread = Some(space.threads[index].read(cx).id().to_owned());
                shell.save();
                shell.watch_selected(cx);
                cx.notify();
            }
        })
        .detach();
        cx.subscribe_in(&chat, window, |shell, chat, _: &Changed, window, cx| {
            if chat.read(cx).archived() {
                shell.remove_archived_member(chat, window, cx);
            }
            shell.watch_selected(cx);
            cx.notify();
        })
        .detach();
        chat
    }

    pub(super) fn load_threads(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(worker) = &self.worker else { return };
        let space = &self.spaces[index];
        let graph = space.graph.downgrade();
        let reply = worker.archive.load(space.project.root.clone());
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.recv().await;
            let _ = cx.update(|window, cx| {
                this.update(cx, |shell, cx| {
                    let Some(i) = shell
                        .spaces
                        .iter()
                        .position(|space| space.graph.downgrade() == graph)
                    else {
                        return;
                    };
                    let Ok(Ok(records)) = result else {
                        shell.error = Some("Couldn’t load threads");
                        cx.notify();
                        return;
                    };
                    let records: Vec<_> = records
                        .into_iter()
                        .filter(|record| {
                            !shell.spaces[i]
                                .threads
                                .iter()
                                .any(|chat| chat.read(cx).id() == record.id)
                        })
                        .collect();
                    if records.is_empty() {
                        return;
                    }
                    let last = shell.spaces[i].project.last_thread.as_deref();
                    let newest = records
                        .iter()
                        .position(|r| !r.archived && Some(r.id.as_str()) == last)
                        .or_else(|| records.iter().position(|r| !r.archived));
                    let default = &shell.spaces[i].project.profile.model;
                    let chats = records
                        .into_iter()
                        .map(|record| {
                            shell.chat(
                                record,
                                default,
                                shell.spaces[i].environment.clone(),
                                window,
                                cx,
                            )
                        })
                        .collect::<Vec<_>>();
                    let space = &mut shell.spaces[i];
                    if let Some(newest) = newest
                        && space.restore_latest
                        && space.threads.len() == 1
                        && space.threads[0].read(cx).blank(cx)
                    {
                        space.threads = chats;
                        space.selected = newest;
                        space.restore_groups(cx);
                        let active_chat = i == shell.active && space.page == Page::Chat;
                        shell.watch_selected(cx);
                        if active_chat {
                            shell.focus_page(window, cx);
                        }
                    } else {
                        space.threads.extend(chats);
                        space.restore_groups(cx);
                    }
                    cx.notify();
                })
            });
        })
        .detach();
    }

    pub(super) fn select_thread(
        &mut self,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space = &mut self.spaces[self.active];
        let Some(index) = space.threads.iter().position(|t| t.entity_id() == id) else {
            return;
        };
        space.restore_latest = false;
        space.selected = index;
        space.reveal_selected(cx);
        space.project.last_thread = Some(space.threads[index].read(cx).id().to_owned());
        self.save();
        self.watch_selected(cx);
        self.show(Page::Chat, window, cx);
    }

    pub(super) fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
        if let Some(thread) = space.threads.iter().find(|t| {
            t.read(cx).blank(cx) && space.project.groups.members(t.read(cx).id()).is_none()
        }) {
            self.select_thread(thread.entity_id(), window, cx);
            return;
        }
        let chat = self.chat(
            Record::new(space.project.root.clone()),
            &space.project.profile.model,
            space.environment.clone(),
            window,
            cx,
        );
        let id = chat.entity_id();
        self.spaces[self.active].threads.insert(0, chat);
        self.select_thread(id, window, cx);
    }

    pub(super) fn thread_list(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let space = &self.spaces[index];
        let mut list = div().flex().flex_col().gap(px(3.)).pb(px(10.));
        let archived = space
            .threads
            .iter()
            .filter(|t| t.read(cx).archived())
            .count();
        let has_pins = space.threads.iter().any(|t| {
            let chat = t.read(cx);
            chat.pinned() && !chat.archived()
        });
        for (hidden, pinned) in [(false, true), (false, false), (true, false)] {
            if has_pins && !hidden {
                list = list.child(
                    div()
                        .debug_selector(move || {
                            if pinned {
                                "pinned-threads".into()
                            } else {
                                "other-threads".into()
                            }
                        })
                        .px(px(10.))
                        .pt(px(if pinned { 2. } else { 8. }))
                        .pb(px(4.))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgba(0xffffffc8))
                        .child(if pinned { "Pinned" } else { "Threads" }),
                );
            }
            if hidden {
                if archived == 0 {
                    break;
                }
                list = list.child(
                    div()
                        .id("archived")
                        .debug_selector(|| "archived".into())
                        .text_color(rgba(0xffffffba))
                        .text_size(px(12.))
                        .px(px(10.))
                        .py(px(5.))
                        .cursor_pointer()
                        .hover(|s| s.text_color(white()))
                        .child(format!(
                            "{}  Archived ({archived})",
                            if space.show_archived { "⌄" } else { "›" }
                        ))
                        .on_click(cx.listener(|this, _, _, cx| {
                            let space = &mut this.spaces[this.active];
                            space.show_archived = !space.show_archived;
                            cx.notify();
                        })),
                );
                if !space.show_archived {
                    break;
                }
            }
            for (i, thread) in space.threads.iter().enumerate() {
                let chat = thread.read(cx);
                if chat.archived() != hidden {
                    continue;
                }
                if let Some(group) = space.project.groups.members(chat.id()) {
                    if group.first().is_none_or(|first| first != chat.id()) {
                        continue;
                    }
                    let indices = space.indices(group, cx);
                    if indices.iter().any(|j| space.threads[*j].read(cx).pinned()) == pinned {
                        list = list.child(self.group_row(index, &indices, cx));
                    }
                } else if hidden || chat.pinned() == pinned {
                    list = list.child(self.thread_row(index, i, false, cx));
                }
            }
        }
        list
    }
}
