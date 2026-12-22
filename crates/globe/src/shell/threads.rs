use super::{Page, Shell};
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Chat> {
        let archive = self.worker.as_ref().map(|w| w.archive.clone());
        let chat = cx.new(|cx| Chat::with_default(record, archive, default.clone(), window, cx));
        cx.subscribe(&chat, |shell, _, _: &Changed, cx| {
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
                        .map(|record| shell.chat(record, default, window, cx))
                        .collect::<Vec<_>>();
                    let space = &mut shell.spaces[i];
                    if let Some(newest) = newest
                        && space.restore_latest
                        && space.threads.len() == 1
                        && space.threads[0].read(cx).blank(cx)
                    {
                        space.threads = chats;
                        space.selected = newest;
                        let active_chat = i == shell.active && space.page == Page::Chat;
                        shell.watch_selected(cx);
                        if active_chat {
                            shell.focus_page(window, cx);
                        }
                    } else {
                        space.threads.extend(chats);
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
                    let listed = chat.archived() == hidden && (hidden || chat.pinned() == pinned);
                    let height = px(if chat.branch_name().is_some() {
                        49.
                    } else {
                        35.
                    });
                    listed.then(|| (i, thread.clone(), height))
                })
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
        rows: Vec<(usize, Entity<Chat>, Pixels)>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let shell = cx.entity();
        let total = rows.iter().fold(-ROW_GAP, |sum, row| sum + row.2 + ROW_GAP);
        canvas(
            move |bounds, window, cx| {
                let view = window.content_mask().bounds;
                let mut top = bounds.top();
                let mut drawn = Vec::new();
                for (i, thread, height) in rows {
                    let origin = point(bounds.left(), top);
                    top += height + ROW_GAP;
                    if origin.y + height <= view.top() || origin.y >= view.bottom() {
                        continue;
                    }
                    let mut row = shell
                        .update(cx, |shell, cx| {
                            shell.thread_row(index, i, &thread, height, cx)
                        })
                        .into_any_element();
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

    fn thread_row(
        &self,
        index: usize,
        i: usize,
        thread: &Entity<Chat>,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let space = &self.spaces[index];
        let id = thread.entity_id();
        let chat = thread.read(cx);
        let (label, color) = chat.badge();
        div()
            .id(("thread", id))
            .debug_selector(move || format!("thread-{i}"))
            .w_full()
            .h(height)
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
                    .when_some(chat.branch_name().map(str::to_owned), |s, branch| {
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
            .on_click(cx.listener(move |this, _, w, cx| this.select_thread(id, w, cx)))
    }
}
