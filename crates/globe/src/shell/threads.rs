use super::{Page, Shell, startup::Threads, thread_groups::Row};
use crate::{
    chat::{Changed, Chat},
    history::Record,
};
use gpui::{prelude::*, *};

const ROW_GAP: Pixels = px(3.);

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
        let chat =
            cx.new(|cx| Chat::with_default(record, archive, default.clone(), environment, cx));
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
        // A streaming reply notifies the chat all the time. The sidebar only
        // draws again for what it shows.
        let mut shown = None;
        cx.observe(&chat, move |_, chat, cx| {
            let summary = Some(chat.read(cx).summary());
            if shown != summary {
                shown = summary;
                cx.notify();
            }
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
            .map(|record| {
                let environment = self.spaces[i].environment.clone();
                self.chat(record, default, environment, window, cx)
            })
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
            space.restore_groups(cx);
            let active_chat = i == self.active && space.page == Page::Chat;
            self.watch_selected(cx);
            if active_chat {
                self.focus_page(window, cx);
            }
        } else {
            space.threads.extend(chats);
            space.restore_groups(cx);
        }
        if visible {
            cx.notify();
        }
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
        let mut list = div().flex().flex_col().gap(ROW_GAP).pb(px(10.));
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
            let rows: Vec<_> = space
                .threads
                .iter()
                .enumerate()
                .filter_map(|(i, thread)| {
                    let chat = thread.read(cx);
                    if chat.archived() != hidden {
                        return None;
                    }
                    if let Some(group) = space.project.groups.members(chat.id()) {
                        if group.first().is_none_or(|first| first != chat.id()) {
                            return None;
                        }
                        let items = space.indices(group, cx);
                        let pin = items.iter().any(|j| space.threads[*j].read(cx).pinned());
                        (pin == pinned).then_some(Row::Group(items))
                    } else {
                        (hidden || chat.pinned() == pinned).then_some(Row::Thread(i))
                    }
                })
                .map(|row| (space.row_height(&row, cx), row))
                .collect();
            if !rows.is_empty() {
                list = list.child(self.thread_rows(index, rows, cx));
            }
        }
        list
    }

    /// Leaves room for every row, and builds the ones in view.
    fn thread_rows(
        &self,
        index: usize,
        rows: Vec<(Pixels, Row)>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let shell = cx.entity();
        let total = rows.iter().fold(-ROW_GAP, |sum, row| sum + row.0 + ROW_GAP);
        canvas(
            move |bounds, window, cx| {
                let view = window.content_mask().bounds;
                let mut top = bounds.top();
                let mut drawn = Vec::new();
                for (height, row) in rows {
                    let origin = point(bounds.left(), top);
                    top += height + ROW_GAP;
                    if origin.y + height <= view.top() || origin.y >= view.bottom() {
                        continue;
                    }
                    let mut row = shell.update(cx, |shell, cx| match row {
                        Row::Thread(i) => shell.thread_row(index, i, false, cx).into_any_element(),
                        Row::Group(items) => shell.group_row(index, &items, cx).into_any_element(),
                    });
                    let room = size(bounds.size.width, height).map(AvailableSpace::Definite);
                    row.prepaint_as_root(origin, room, window, cx);
                    drawn.push(row);
                }
                drawn
            },
            |_, drawn, window, cx| {
                for mut row in drawn {
                    row.paint(window, cx);
                }
            },
        )
        .w_full()
        .h(total)
    }
}
