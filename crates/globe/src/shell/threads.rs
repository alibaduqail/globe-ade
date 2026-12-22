use super::{Page, Shell, startup::Threads};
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
        cx: &mut Context<Self>,
    ) -> Entity<Chat> {
        let archive = self.worker.as_ref().map(|w| w.archive.clone());
        let chat = cx.new(|cx| Chat::with_default(record, archive, default.clone(), cx));
        cx.subscribe(&chat, |shell, _, _: &Changed, cx| {
            shell.watch_selected(cx);
            cx.notify();
        })
        .detach();
        chat
    }

    pub(super) fn load_threads(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(worker) = &self.worker else { return };
        let reply = worker.archive.load(self.spaces[index].project.root.clone());
        self.await_threads(index, reply, window, cx);
    }

    /// Lists threads that have already been read at once, so that the first
    /// frame shows them.
    pub(super) fn receive_threads(
        &mut self,
        index: usize,
        reply: Threads,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match reply.try_recv() {
            Ok(result) => self.list_threads(index, result, window, cx),
            Err(_) => self.await_threads(index, reply, window, cx),
        }
    }

    fn await_threads(
        &self,
        index: usize,
        reply: Threads,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let graph = self.spaces[index].graph.downgrade();
        cx.spawn_in(window, async move |this, cx| {
            let result = reply
                .recv()
                .await
                .unwrap_or_else(|_| Err("Thread loading stopped.".into()));
            let _ = cx.update(|window, cx| {
                this.update(cx, |shell, cx| {
                    if let Some(i) = shell
                        .spaces
                        .iter()
                        .position(|space| space.graph.downgrade() == graph)
                    {
                        shell.list_threads(i, result, window, cx);
                    }
                })
            });
        })
        .detach();
    }

    fn list_threads(
        &mut self,
        i: usize,
        result: Result<Vec<Record>, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Ok(records) = result else {
            self.error = Some("Couldn’t load threads");
            cx.notify();
            return;
        };
        let records: Vec<_> = records
            .into_iter()
            .filter(|record| {
                !self.spaces[i]
                    .threads
                    .iter()
                    .any(|chat| chat.read(cx).id() == record.id)
            })
            .collect();
        if records.is_empty() {
            return;
        }
        let last = self.spaces[i].project.last_thread.as_deref();
        let newest = records
            .iter()
            .position(|r| !r.archived && Some(r.id.as_str()) == last)
            .or_else(|| records.iter().position(|r| !r.archived));
        let default = &self.spaces[i].project.profile.model;
        let chats = records
            .into_iter()
            .map(|record| self.chat(record, default, cx))
            .collect::<Vec<_>>();
        // The switcher shows running agents in every space, but a thread read
        // from disk has none. The rest of a space only shows while it is visible.
        let visible = i == self.active || self.slide.as_ref().is_some_and(|slide| slide.from == i);
        let space = &mut self.spaces[i];
        if let Some(newest) = newest
            && space.restore_latest
            && space.threads.len() == 1
            && space.threads[0].read(cx).blank(cx)
        {
            space.threads = chats;
            space.selected = newest;
            let active_chat = i == self.active && space.page == Page::Chat;
            self.watch_selected(cx);
            if active_chat {
                self.focus_page(window, cx);
            }
        } else {
            space.threads.extend(chats);
        }
        if visible {
            cx.notify();
        }
    }

    fn select_thread(&mut self, id: EntityId, window: &mut Window, cx: &mut Context<Self>) {
        let space = &mut self.spaces[self.active];
        let Some(index) = space.threads.iter().position(|t| t.entity_id() == id) else {
            return;
        };
        space.restore_latest = false;
        space.selected = index;
        space.project.last_thread = Some(space.threads[index].read(cx).id().to_owned());
        self.save();
        self.watch_selected(cx);
        self.show(Page::Chat, window, cx);
    }

    pub(super) fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
        if let Some(thread) = space.threads.iter().find(|t| t.read(cx).blank(cx)) {
            self.select_thread(thread.entity_id(), window, cx);
            return;
        }
        let chat = self.chat(
            Record::new(space.project.root.clone()),
            &space.project.profile.model,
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
                let id = thread.entity_id();
                let chat = thread.read(cx);
                if chat.archived() != hidden || (!hidden && chat.pinned() != pinned) {
                    continue;
                }
                let (label, color) = chat.badge();
                let branch = chat.branch_name().map(str::to_owned);
                list = list.child(
                    div()
                        .id(("thread", id))
                        .debug_selector(move || format!("thread-{i}"))
                        .h(px(if branch.is_some() { 49. } else { 35. }))
                        .px(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(9.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgba(0xffffff19)))
                        .when(space.page == Page::Chat && space.selected == i, |s| {
                            s.bg(rgba(0xffffff26))
                        })
                        .child(div().size(px(7.)).rounded_full().bg(rgb(color)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .overflow_hidden()
                                .child(div().truncate().child(chat.title().to_owned()))
                                .when_some(branch, |s, branch| {
                                    s.child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(rgba(0xffffffaa))
                                            .child(branch),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(11.))
                                .text_color(rgba(0xffffffcb))
                                .child(label),
                        )
                        .on_click(cx.listener(move |this, _, w, cx| this.select_thread(id, w, cx))),
                );
            }
        }
        list
    }
}
