//! A group stores IDs in pane order. Sidebar rows and panes share the same chat entities.
use super::{Page, Shell, Space, pane::reusable, sidebar::SpaceTip};
use crate::chat::Chat;
use gpui::{prelude::*, *};
use std::collections::HashSet;

const GROUP_GAP: Pixels = px(2.);
const GROUP_HEADER: Pixels = px(26.);
/// The padding and the border of a group, on one side.
const GROUP_EDGE: Pixels = px(5.);

/// One entry of the sidebar list, by index into the threads of its space.
pub(super) enum Row {
    Thread(usize),
    Group(Vec<usize>),
}

#[derive(Clone, Copy)]
struct DragThread {
    space: EntityId,
    thread: EntityId,
}

struct Preview {
    title: String,
    offset: Point<Pixels>,
}

fn split_icon() -> Div {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(px(16.))
        .h(px(13.))
        .rounded(px(3.))
        .border_1()
        .border_color(rgba(0xffffffca))
        .child(div().w(px(1.)).h_full().bg(rgba(0xffffffca)))
}

impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.offset.x + px(12.))
            .pt(self.offset.y + px(8.))
            .child(
                div()
                    .debug_selector(|| "thread-drag".into())
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .rounded(px(10.))
                    .shadow_lg()
                    .px(px(12.))
                    .py(px(9.))
                    .max_w(px(245.))
                    .border_1()
                    .border_color(rgba(0xffffff40))
                    .bg(rgb(0x393345))
                    .text_color(white())
                    .font_family(".SystemUIFont")
                    .text_size(px(13.))
                    .child(split_icon())
                    .child(div().truncate().child(self.title.clone())),
            )
    }
}

impl Space {
    pub(super) fn indices(&self, ids: &[String], cx: &App) -> Vec<usize> {
        ids.iter()
            .filter_map(|id| {
                self.threads
                    .iter()
                    .position(|thread| thread.read(cx).id() == id)
            })
            .collect()
    }

    fn thread_height(&self, i: usize, cx: &App) -> Pixels {
        px(if self.threads[i].read(cx).branch_name().is_some() {
            49.
        } else {
            35.
        })
    }

    /// The list places rows without laying out the ones out of view, so this
    /// must match what `thread_row` and `group_row` draw.
    pub(super) fn row_height(&self, row: &Row, cx: &App) -> Pixels {
        match row {
            Row::Thread(i) => self.thread_height(*i, cx),
            Row::Group(items) => items.iter().fold(GROUP_HEADER + GROUP_EDGE * 2., |sum, i| {
                sum + GROUP_GAP + self.thread_height(*i, cx)
            }),
        }
    }

    pub(super) fn panes(&self, cx: &App) -> Vec<usize> {
        let id = self.threads[self.selected].read(cx).id();
        self.project
            .groups
            .members(id)
            .map_or_else(|| vec![self.selected], |ids| self.indices(ids, cx))
    }

    pub(super) fn restore_groups(&mut self, cx: &App) {
        let live: HashSet<_> = self
            .threads
            .iter()
            .map(|thread| thread.read(cx))
            .filter(|chat| !chat.archived())
            .map(Chat::id)
            .collect();
        self.project.groups.retain(|id| live.contains(id));
        self.reveal_selected(cx);
    }

    pub(super) fn reveal_selected(&self, cx: &App) {
        if let Some(pos) = self.panes(cx).iter().position(|i| *i == self.selected) {
            self.pane_scroll.scroll_to_item(pos);
        }
    }
}

impl Shell {
    pub(super) fn focused_chat(&self, w: &Window, cx: &App) -> Entity<Chat> {
        let space = &self.spaces[self.active];
        if space.page == Page::Chat {
            for i in space.panes(cx) {
                let thread = &space.threads[i];
                if thread.read(cx).pane_focus.contains_focused(w, cx) {
                    return thread.clone();
                }
            }
        }
        space.threads[space.selected].clone()
    }

    fn join_threads(
        &mut self,
        source: DragThread,
        target: EntityId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space = &mut self.spaces[self.active];
        if source.space != space.graph.entity_id() || source.thread == target {
            return;
        }
        let live = |id| {
            space
                .threads
                .iter()
                .find(|t| t.entity_id() == id && !t.read(cx).archived())
                .cloned()
        };
        let (Some(from), Some(to)) = (live(source.thread), live(target)) else {
            return;
        };
        if space
            .project
            .groups
            .join(from.read(cx).id(), to.read(cx).id())
        {
            for thread in [from, to] {
                thread.update(cx, |chat, cx| chat.remember_group_member(cx));
            }
            self.select_thread(source.thread, w, cx);
        }
    }

    fn detach_thread(&mut self, id: EntityId, w: &mut Window, cx: &mut Context<Self>) {
        let space = &mut self.spaces[self.active];
        if let Some(thread) = space.threads.iter().find(|t| t.entity_id() == id)
            && space.project.groups.detach(thread.read(cx).id())
        {
            self.select_thread(id, w, cx);
        }
    }

    pub(super) fn remove_archived_member(
        &mut self,
        thread: &Entity<Chat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = thread.read(cx).id();
        let Some((index, space)) = self
            .spaces
            .iter_mut()
            .enumerate()
            .find(|(_, s)| s.threads.contains(thread))
        else {
            return;
        };
        let Some(group) = space.project.groups.members(id) else {
            return;
        };
        let next = space
            .indices(group, cx)
            .into_iter()
            .find(|i| space.threads[*i] != *thread);
        space.project.groups.detach(id);
        if space.threads[space.selected] == *thread
            && let Some(next) = next
        {
            space.selected = next;
            space.project.last_thread = Some(space.threads[next].read(cx).id().to_owned());
            space.reveal_selected(cx);
        }
        if index == self.active && space.page == Page::Chat {
            self.focus_page(window, cx);
        }
        self.save();
    }

    fn ungroup(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let space = &mut self.spaces[self.active];
        let Some(&left) = space.panes(cx).first() else {
            return;
        };
        let thread = &space.threads[left];
        if space.project.groups.ungroup(thread.read(cx).id()) {
            let id = thread.entity_id();
            self.select_thread(id, w, cx);
        }
    }

    pub(super) fn thread_content(
        &self,
        index: usize,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let space = &self.spaces[index];
        let panes = space.panes(cx);
        if panes.len() < 2 {
            return div()
                .size_full()
                .child(reusable(&space.threads[space.selected], window));
        }
        let first = space.threads[panes[0]].entity_id();
        let second = space.threads[panes[1]].entity_id();
        let space_id = space.graph.entity_id();
        let action = |id: &'static str, label: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Button)
                .aria_label(label)
                .cursor_pointer()
                .px(px(9.))
                .py(px(4.))
                .rounded(px(6.))
                .hover(|s| s.bg(rgba(0xffffff14)).text_color(white()))
                .child(label)
        };
        let bar = div()
            .h(px(36.))
            .flex_shrink_0()
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(rgba(0xffffff12))
            .text_size(px(12.))
            .text_color(rgb(0xcac5dd))
            .child(split_icon())
            .child(format!("{} threads", panes.len()))
            .child(div().flex_1())
            .when(panes.len() == 2, |s| {
                s.child(action("swap-panes", "Swap").on_click(cx.listener(
                    move |this, _, w, cx| {
                        this.join_threads(
                            DragThread {
                                space: space_id,
                                thread: second,
                            },
                            first,
                            w,
                            cx,
                        );
                    },
                )))
            })
            .child(
                action("close-split", "Ungroup")
                    .on_click(cx.listener(|this, _, w, cx| this.ungroup(w, cx))),
            );
        let mut strip = div()
            .id("thread-split")
            .flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_x_scroll()
            .track_scroll(&space.pane_scroll);
        for (pos, i) in panes.into_iter().enumerate() {
            let thread = &space.threads[i];
            strip = strip.child(
                div()
                    .id(("pane", thread.entity_id()))
                    .debug_selector(move || format!("thread-pane-{pos}"))
                    .track_focus(&thread.read(cx).pane_focus)
                    .flex_1()
                    .min_w(px(424.))
                    .h_full()
                    .overflow_hidden()
                    .when(pos > 0, |s| s.border_l_1().border_color(rgb(0x4a4656)))
                    .child(
                        div()
                            .size_full()
                            .debug_selector(move || match pos {
                                0 => "split-left".into(),
                                1 => "split-right".into(),
                                _ => format!("split-{pos}"),
                            })
                            .child(reusable(thread, window)),
                    ),
            );
        }
        div().size_full().flex().flex_col().child(bar).child(strip)
    }

    pub(super) fn group_row(&self, index: usize, items: &[usize], cx: &mut Context<Self>) -> Div {
        let space = &self.spaces[index];
        let active = space.page == Page::Chat && items.contains(&space.selected);
        let mut group = div()
            .debug_selector(|| "thread-group".into())
            .w_full()
            .flex()
            .flex_col()
            .gap(GROUP_GAP)
            .rounded(px(11.))
            .border_1()
            .border_color(rgba(if active { 0xffffff54 } else { 0xffffff25 }))
            .bg(rgba(if active { 0xffffff15 } else { 0x00000014 }))
            .p(GROUP_EDGE - px(1.));
        let first = space.threads[items[0]].entity_id();
        let header = div()
            .id(("group", first))
            .debug_selector(|| format!("thread-group-{}", items[0]))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(7.))
            .h(GROUP_HEADER)
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(rgba(0xffffffde))
            .cursor_pointer()
            .child(split_icon())
            .child("Thread group")
            .child(div().flex_1())
            .child(items.len().to_string())
            .on_click(cx.listener(move |this, _, w, cx| this.select_thread(first, w, cx)));
        group = group.child(Self::drop_target(
            header,
            space.graph.entity_id(),
            first,
            cx,
        ));
        for &i in items {
            group = group.child(self.thread_row(index, i, true, cx));
        }
        group
    }

    fn drop_target(
        row: Stateful<Div>,
        space: EntityId,
        id: EntityId,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        row.drag_over::<DragThread>(move |style, drag, _, _| {
            if drag.space == space && drag.thread != id {
                style
                    .bg(rgba(0xffffff42))
                    .border_1()
                    .border_color(rgba(0xffffffdd))
            } else {
                style
            }
        })
        .on_drop(cx.listener(move |this, drag: &DragThread, w, cx| {
            if drag.space == space {
                this.join_threads(*drag, id, w, cx);
            }
        }))
    }

    pub(super) fn thread_row(
        &self,
        index: usize,
        i: usize,
        grouped: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let space = &self.spaces[index];
        let thread = &space.threads[i];
        let id = thread.entity_id();
        let chat = thread.read(cx);
        let (label, color) = chat.badge();
        let branch = chat.branch_name().map(str::to_owned);
        let mut row = div()
            .id(("thread", id))
            .debug_selector(move || format!("thread-{i}"))
            .group("thread-row")
            .w_full()
            .h(space.thread_height(i, cx))
            .flex_shrink_0()
            .px(px(9.))
            .flex()
            .items_center()
            .gap(px(7.))
            .rounded(px(8.))
            .cursor_pointer()
            .hover(|s| s.bg(rgba(0xffffff19)))
            .when(space.page == Page::Chat && space.selected == i, |s| {
                s.bg(rgba(0xffffff26))
            })
            .child(
                div()
                    .size(px(7.))
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(rgb(color)),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .child(div().truncate().child(chat.title().to_owned()))
                    .when_some(branch, |s, b| {
                        s.child(
                            div()
                                .truncate()
                                .text_size(px(11.))
                                .text_color(rgba(0xffffffaa))
                                .child(b),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(11.))
                    .text_color(rgba(0xffffffcb))
                    .child(label),
            )
            .on_click(cx.listener(move |this, _, w, cx| this.select_thread(id, w, cx)));
        if chat.archived() {
            return row;
        }
        let source = DragThread {
            space: space.graph.entity_id(),
            thread: id,
        };
        let title = chat.title().to_owned();
        row = Self::drop_target(row, source.space, id, cx).on_drag(
            source,
            move |_, offset, _, cx| {
                cx.new(|_| Preview {
                    title: title.clone(),
                    offset,
                })
            },
        );
        let selected = &space.threads[space.selected];
        if grouped || (space.selected != i && !selected.read(cx).archived()) {
            let target = selected.entity_id();
            let (name, tip) = if grouped {
                ("detach-thread", "Remove from group")
            } else {
                ("split-thread", "Open beside current thread")
            };
            row = row.child(
                div()
                    .id((name, id))
                    .debug_selector(move || format!("{name}-{i}"))
                    .role(Role::Button)
                    .aria_label(tip)
                    .tooltip(move |_, cx| cx.new(|_| SpaceTip(tip.into())).into())
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .size(px(21.))
                    .opacity(0.6)
                    .group_hover("thread-row", |s| s.opacity(1.))
                    .hover(|s| s.bg(rgba(0xffffff26)))
                    .when(grouped, |s| s.text_size(px(15.)).child("×"))
                    .when(!grouped, |s| s.child(split_icon()))
                    .on_click(cx.listener(move |this, _, w, cx| {
                        cx.stop_propagation();
                        if grouped {
                            this.detach_thread(id, w, cx);
                        } else {
                            this.join_threads(source, target, w, cx);
                        }
                    })),
            );
        }
        row
    }
}
