//! A group stores IDs in pane order. Sidebar rows and panes share the same chat entities.
use super::{
    Page, Shell, Space,
    appearance::rows::{List as ThreadList, Parts},
    pane::reusable,
    status::{self, Mark},
};
use crate::{
    chat::{self, Chat, State},
    glyph,
    history::millis,
    logo,
    press::Press,
    ui::{self, Tip, button},
    work::{self, Part},
};
use gpui::{prelude::*, *};
use std::{collections::HashSet, time::SystemTime};

pub(super) const DROP_HINT: u32 = 0xf2f1f7;
/// Reserve the project, title and branch lines before the row is in view.
const THREAD: Pixels = px(74.);
const GROUP_GAP: Pixels = px(2.);
const GROUP_HEADER: Pixels = px(26.);
/// The padding and the border of a group, on one side.
const GROUP_EDGE: Pixels = px(5.);

/// One entry of the sidebar list, by index into the threads of its space.
pub(super) enum Row {
    Thread(usize),
    Group(Vec<usize>),
}

impl Row {
    pub(super) fn members(&self) -> &[usize] {
        match self {
            Self::Thread(i) => std::slice::from_ref(i),
            Self::Group(items) => items,
        }
    }

    pub(super) fn first(&self) -> usize {
        self.members()[0]
    }

    /// The list places rows without laying out the ones out of view, so this
    /// must match what `thread_row` and `group_row` draw.
    pub(super) fn height(&self, project: usize, list: &ThreadList) -> Pixels {
        let height = |&i| {
            list.custom
                .get(&(project, i))
                .map_or(THREAD, |r| r.height())
        };
        match self {
            Self::Thread(i) => height(i),
            Self::Group(items) => items.iter().fold(GROUP_HEADER + GROUP_EDGE * 2., |sum, i| {
                sum + GROUP_GAP + height(i)
            }),
        }
    }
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

impl Render for Preview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .pl(self.offset.x + px(12.))
            // Below the row under the pointer, which says what a drop does.
            .pt(self.offset.y + px(22.))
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
                    .child(glyph::SPLIT.draw(px(16.), white()))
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

    pub(super) fn panes(&self, cx: &App) -> Vec<usize> {
        if let Some(pair) = self.side_chat_panes(cx) {
            return pair;
        }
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
            .filter(|chat| chat.with_summary(|chat| chat.open()))
            .map(Chat::id)
            .collect();
        self.project.groups.retain(|id| live.contains(id));
        self.reveal_selected(cx);
    }

    /// Whether there is no room for two threads side by side.
    pub(super) fn shows_one(&self) -> bool {
        // Nothing was drawn yet at first.
        let room = self.pane_room.get();
        room > px(0.) && room < crate::split::BOTH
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
                if thread.read(cx).pane_focused(w, cx) {
                    return thread.clone();
                }
            }
        }
        space.threads[space.selected].clone()
    }

    /// Opens a thread to the right of the selected one.
    pub(super) fn split_with_current(
        &mut self,
        id: EntityId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space = &self.spaces[self.active];
        let source = DragThread {
            space: space.id(),
            thread: id,
        };
        let target = space.threads[space.selected].entity_id();
        self.join_threads(source, target, w, cx);
    }

    fn join_threads(
        &mut self,
        source: DragThread,
        target: EntityId,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(project) = self.find(source.space) else {
            return;
        };
        let space = &mut self.spaces[project];
        if source.thread == target {
            return;
        }
        let live = |id| {
            space
                .threads
                .iter()
                .find(|t| t.entity_id() == id && t.read(cx).summary().open())
                .cloned()
        };
        let (Some(from), Some(to)) = (live(source.thread), live(target)) else {
            return;
        };
        if from.read(cx).is_side_chat() || to.read(cx).is_side_chat() {
            return;
        }
        if space
            .project
            .groups
            .join(from.read(cx).id(), to.read(cx).id())
        {
            for thread in [&from, &to] {
                thread.update(cx, |chat, cx| chat.remember_group_member(cx));
            }
            self.open_thread(&from, w, cx);
        }
    }

    pub(super) fn detach_thread(&mut self, id: EntityId, w: &mut Window, cx: &mut Context<Self>) {
        for space in &mut self.spaces {
            if let Some(thread) = space.threads.iter().find(|t| t.entity_id() == id).cloned()
                && space.project.groups.detach(thread.read(cx).id())
            {
                self.open_thread(&thread, w, cx);
                return;
            }
        }
    }

    /// Takes a settled thread out of its group.
    pub(super) fn remove_closed_member(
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
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let space = &self.spaces[index];
        let panes = space.panes(cx);
        if panes.len() < 2 {
            let chat = &space.threads[space.selected];
            if self.popped(chat) {
                return self.popout_placeholder(chat, cx);
            }
            space.threads[space.selected].update(cx, |chat, cx| chat.stand_back(false, cx));
            return div()
                .size_full()
                .child(reusable(&space.threads[space.selected], window));
        }
        let first = space.threads[panes[0]].entity_id();
        let second = space.threads[panes[1]].entity_id();
        let space_id = space.id();
        let action = |id: &'static str, label: &'static str| button(id, label).small().quiet();
        let one = space.shows_one();
        let selected = panes.iter().position(|i| *i == space.selected);
        let at = selected.unwrap_or_default();
        let next = space.threads[panes[(at + 1) % panes.len()]].entity_id();
        let bar = div()
            .h(px(36.))
            .flex_shrink_0()
            .px(px(14.))
            .flex()
            .items_center()
            .gap(px(8.))
            .border_b_1()
            .border_color(ui::BORDER)
            .text_size(px(12.))
            .text_color(ui::MUTED)
            .child(glyph::SPLIT.draw(px(16.), ui::MUTED))
            .child(match one {
                true => format!("Split view · {} of {}", at + 1, panes.len()),
                false => format!("Split view · {} threads", panes.len()),
            })
            .child(div().flex_1())
            .when(one, |s| {
                s.child(
                    action("next-pane", "Next thread")
                        .tip("Shows the other one. In a wider window they are side by side")
                        .acts_on(next)
                        .on_click(cx.listener(|this, next, w, cx| {
                            this.select_thread(*next, w, cx);
                        })),
                )
            })
            .when(panes.len() == 2 && !one, |s| {
                s.child(
                    action("swap-panes", "Swap")
                        .acts_on((first, second))
                        .on_click(cx.listener(move |this, &(first, second), w, cx| {
                            this.join_threads(
                                DragThread {
                                    space: space_id,
                                    thread: second,
                                },
                                first,
                                w,
                                cx,
                            );
                        })),
                )
            })
            .child(
                action("close-split", "Close split view")
                    .acts_on(first)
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
        // Where two don't fit, only the one in front is drawn. Nothing can be typed or
        // answered in the other one, and what arrives there stays unread.
        let panes = panes.into_iter().enumerate();
        for (pos, i) in panes.filter(|(pos, _)| !one || selected == Some(*pos)) {
            let thread = &space.threads[i];
            let front = selected == Some(pos);
            if self.popped(thread) {
                strip = strip.child(
                    div()
                        .flex_grow(1.)
                        .flex_shrink_0()
                        .min_w(px(300.))
                        .h_full()
                        .child(self.popout_placeholder(thread, cx)),
                );
                continue;
            }
            let chat = thread.downgrade();
            let focus = thread.update(cx, |chat, cx| {
                chat.stand_back(!front, cx);
                chat.pane_focus(window, cx)
            });
            let unread = thread.read(cx).with_summary(|chat| chat.unread);
            let receipt = unread.then(|| {
                let thread = thread.clone();
                canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let visible = bounds.intersect(&window.content_mask().bounds);
                        if window.is_window_active() && !visible.is_empty() {
                            cx.defer(move |cx| thread.update(cx, Chat::mark_read));
                        }
                    },
                )
                .absolute()
                .inset_0()
            });
            strip = strip.child(
                div()
                    .id(("pane", thread.entity_id()))
                    .debug_selector(move || format!("thread-pane-{pos}"))
                    .track_focus(&focus)
                    // A click beside the text gives the pane the keyboard.
                    .on_key_down(move |event, window, cx| {
                        let _ = chat.update(cx, |chat, cx| {
                            chat.type_from_anywhere(event, window, cx);
                        });
                    })
                    .relative()
                    .flex_grow(1.)
                    .flex_shrink_0()
                    // Half of one is of no use, so where two don't fit each has all of it.
                    .map(|pane| match one {
                        true => pane.w_full(),
                        false => pane.flex_basis(crate::split::LEAST),
                    })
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
                    )
                    .children(receipt)
                    .when(front, |pane| {
                        pane.child(
                            div()
                                .debug_selector(|| "pane-in-front".into())
                                .absolute()
                                .top_0()
                                .left_0()
                                .right_0()
                                .h(px(2.))
                                .bg(ui::ACCENT),
                        )
                    }),
            );
        }
        // A narrower window can leave the selected pane outside, and the keyboard
        // with it. This runs before the strip takes its place.
        let (scroll, room) = (space.pane_scroll.clone(), space.pane_room.clone());
        let shell = cx.entity().downgrade();
        let keep_in_view = canvas(
            move |bounds, window, cx| {
                let now = bounds.size.width;
                if room.replace(now) == now {
                    return;
                }
                if let Some(at) = selected {
                    scroll.scroll_to_item(at);
                }
                if one != (now < crate::split::BOTH) {
                    // The panes get another width now, and the one in front another place.
                    window.defer(cx, move |_, cx| {
                        if let Some(at) = selected {
                            scroll.scroll_to_item(at);
                        }
                        let _ = shell.update(cx, |_, cx| cx.notify());
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .child(keep_in_view)
            .when(space.side_chat_panes(cx).is_none(), |s| s.child(bar))
            .child(strip)
    }

    pub(super) fn group_row(
        &self,
        index: usize,
        items: &[usize],
        list: &ThreadList,
        cx: &mut Context<Self>,
    ) -> Div {
        let space = &self.spaces[index];
        let active =
            self.active == index && space.page == Page::Chat && items.contains(&space.selected);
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
        let open = space.threads[items[0]].clone();
        let first = open.entity_id();
        let header = div()
            .id(("group", first))
            .debug_selector(|| format!("thread-group-{}", items[0]))
            .role(Role::Button)
            .aria_label(format!("Split view, {} threads", items.len()))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(7.))
            .h(GROUP_HEADER)
            .flex_shrink_0()
            .text_size(px(12.))
            .text_color(ui::SIDE_MUTED)
            .cursor_pointer()
            .child(glyph::SPLIT.draw(px(16.), ui::SIDE_MUTED))
            .child("Split view")
            .child(div().flex_1())
            .child(items.len().to_string())
            .acts_on(first)
            .on_click(cx.listener(move |this, _, w, cx| this.open_thread(&open, w, cx)));
        group = group.child(self.drop_target(header, index, items[0], cx));
        for &i in items {
            group = group.child(self.thread_row(index, i, true, list, cx));
        }
        group
    }

    /// Marks a row as a place to drop a thread. While one is over it, the row
    /// says what dropping does.
    fn drop_target(
        &self,
        row: Stateful<Div>,
        index: usize,
        i: usize,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let space = &self.spaces[index];
        let id = space.threads[i].entity_id();
        let groups = &space.project.groups;
        let group = groups.members(space.threads[i].read(cx).id());
        let lifted = self.lifted.filter(|&id| {
            cx.has_active_drag() && space.threads.iter().any(|thread| thread.entity_id() == id)
        });
        let verb = match group {
            None => "Split",
            Some(ids) => {
                let within = space.threads.iter().any(|thread| {
                    Some(thread.entity_id()) == lifted
                        && ids.iter().any(|id| id == thread.read(cx).id())
                });
                if within { "Swap" } else { "Add" }
            }
        };
        let home = space.id();
        row.group("thread-row")
            .relative()
            .when(lifted.is_some() && lifted != Some(id), |s| {
                s.child(
                    div()
                        .debug_selector(move || format!("drop-hint-{i}"))
                        .absolute()
                        .right(px(6.))
                        .invisible()
                        // GPUI skips drag styles without a hit area, which a group adds.
                        .group("drop-hint")
                        .group_drag_over::<DragThread>("thread-row", |s| s.visible())
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .h(px(24.))
                        .px(px(8.))
                        .rounded(px(7.))
                        .bg(rgb(DROP_HINT))
                        .text_color(rgb(0x272032))
                        .text_size(px(12.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(verb),
                )
            })
            .drag_over::<DragThread>(move |style, drag, _, _| {
                if drag.space == home && drag.thread != id {
                    style
                        .bg(rgba(0xffffff42))
                        .border_1()
                        .border_color(rgba(0xffffffdd))
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, drag: &DragThread, w, cx| {
                if drag.space == home {
                    this.join_threads(*drag, id, w, cx);
                }
            }))
    }

    pub(super) fn thread_row(
        &self,
        index: usize,
        i: usize,
        grouped: bool,
        list: &ThreadList,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        work::drew(Part::ThreadRow);
        let space = &self.spaces[index];
        let thread = &space.threads[i];
        let id = thread.entity_id();
        let chat = thread.read(cx).summary();
        let mark = Mark::of(&chat);
        let state = status::state(&chat);
        let title = chat.title.to_string();
        let now = millis(SystemTime::now());
        let twins = &list.twins;
        let line = status::line(&chat, twins.get(&i), now, cx);
        let active = self.active == index;
        let selected = active && space.page == Page::Chat && space.selected == i;
        let lifted = self.lifted == Some(id) && cx.has_active_drag();
        let name = space.project.name();
        let provider = chat.model.provider;
        let mut label = format!("{name}, {title}, {state}, {line}, {}", provider.name());
        let topic = chat
            .group
            .as_ref()
            .map(|group| globe_core::readable::visible(&group.name));
        if let Some(topic) = &topic {
            label.push_str(", topic ");
            label.push_str(topic);
        }
        if let Some(branch) = chat.branch.as_deref()
            && !line.contains(branch)
        {
            label.push_str(", branch ");
            label.push_str(branch);
        }
        if chat.bypass {
            label.push_str(", never asks for permission");
        }
        let heading = div()
            .debug_selector(move || format!("thread-title-{index}-{i}"))
            .text_size(ui::pt(14.))
            .line_height(ui::pt(20.))
            .text_color(if selected || chat.unread {
                ui::STRONG
            } else {
                ui::TEXT
            })
            .when(selected || chat.unread || chat.needs_attention, |s| {
                s.font_weight(FontWeight::MEDIUM)
            })
            .child(title.clone());
        let icon = space.project.monogram(16.);
        let project = div()
            .debug_selector(move || format!("thread-project-{index}-{i}"))
            .flex_1()
            .min_w_0();
        let project = match topic {
            None => project.truncate().child(name.clone()),
            Some(topic) => project
                .flex()
                .gap(px(5.))
                .child(div().min_w_0().truncate().child(name.clone()))
                .child(
                    div()
                        .debug_selector(move || format!("thread-topic-{index}-{i}"))
                        .min_w_0()
                        .truncate()
                        .text_color(ui::TEXT)
                        .child(format!("#{topic}")),
                ),
        };
        let provider = logo::mark(provider, px(14.))
            .debug_selector(move || format!("thread-provider-{index}-{i}"))
            .opacity(0.75);
        let time = match mark {
            Some(mark) => div()
                .id(("thread-status", id))
                .debug_selector(move || {
                    if active {
                        format!("thread-status-{i}")
                    } else {
                        format!("thread-status-{index}-{i}")
                    }
                })
                .flex()
                .items_center()
                .gap(px(4.))
                .flex_shrink_0()
                .font_weight(FontWeight::MEDIUM)
                .text_color(mark.ink())
                .child(mark.icon(px(13.), cx))
                .child(mark.caption())
                .into_any_element(),
            None => div()
                .debug_selector(move || format!("thread-age-{index}-{i}"))
                .flex_shrink_0()
                .child(status::elapsed(chat.used_ms, now))
                .into_any_element(),
        };
        let warning = chat.bypass.then(|| {
            div()
                .id(("thread-bypass", id))
                .debug_selector(move || format!("thread-bypass-{i}"))
                .flex_shrink_0()
                .tooltip(Tip::view("Never asks for permission"))
                .child(chat::never_asks(px(13.)))
        });
        let custom = list.custom.get(&(index, i));
        let content = if let Some(row) = custom {
            row.arrange(
                &list.layout,
                Parts {
                    title: heading,
                    icon,
                    project,
                    time,
                    status: mark.is_some(),
                    provider: provider.into_any_element(),
                    warning: warning.map(IntoElement::into_any_element),
                    branch: chat.branch.as_deref().map(str::to_owned),
                },
            )
        } else {
            let metadata = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .h(px(18.))
                .line_height(ui::pt(16.))
                .text_size(ui::pt(12.))
                .text_color(ui::SIDE_MUTED)
                .child(icon)
                .child(project)
                .child(time);
            let detail = match chat.branch.as_deref() {
                _ if chat.visibility.snoozed() => line,
                Some(branch) => branch.to_owned(),
                None if twins.contains_key(&i)
                    || chat.note.is_some()
                    || chat.queued > 0
                    || chat.unsent
                    || chat.outside > 0
                    || chat.pull.is_some()
                    || chat.goes_on_ms.is_some() =>
                {
                    line
                }
                None => crate::models::name(&chat.model, cx),
            };
            let lower = div()
                .flex()
                .items_center()
                .gap(px(5.))
                .h(px(17.))
                .text_size(ui::pt(12.))
                .line_height(ui::pt(16.))
                .text_color(ui::SIDE_MUTED)
                .when(chat.branch.is_some(), |s| {
                    s.child(glyph::BRANCH.draw(px(13.), ui::SIDE_MUTED))
                })
                .child(
                    div()
                        .debug_selector(move || {
                            if active {
                                format!("thread-line-{i}")
                            } else {
                                format!("thread-line-{index}-{i}")
                            }
                        })
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .child(detail),
                )
                .children(warning)
                .child(provider);
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .overflow_hidden()
                .child(metadata)
                .child(heading.truncate())
                .child(lower)
        };
        let menu_for = thread.clone();
        let open = thread.clone();
        let row = div()
            .id(("thread", id))
            .debug_selector(move || {
                if active {
                    format!("thread-{i}")
                } else {
                    format!("thread-{index}-{i}")
                }
            })
            .role(Role::Button)
            .aria_label(label)
            .aria_selected(selected)
            .when(self.thread_menu.is_none(), |row| {
                row.tooltip(Tip::view(format!(
                    "{name}\n{}",
                    status::tip(&chat, now, cx)
                )))
            })
            .w_full()
            .h(custom.map_or(THREAD, |r| r.height()))
            .flex_shrink_0()
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(6.))
            .rounded(px(7.))
            .cursor_pointer()
            .when(chat.drafted, |s| {
                let ink = rgb(chat::color(State::Draft));
                s.relative().child(
                    div()
                        .debug_selector(move || format!("draft-line-{i}"))
                        .absolute()
                        .bottom_0()
                        .left(px(10.))
                        .right(px(10.))
                        .h(px(2.))
                        .rounded_full()
                        .bg(ink),
                )
            })
            .map(|s| match selected {
                true => s.bg(ui::SIDE_SELECTED),
                false => s.hover(|s| s.bg(ui::SIDE_HOVER)),
            })
            .when(lifted, |s| s.opacity(0.45))
            .child(content)
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, w, cx| {
                    // Otherwise the press gives the focus to the page.
                    w.prevent_default();
                    this.open_thread_menu(&menu_for, event.position, w, cx);
                }),
            )
            .acts_on((space.id(), id))
            .on_click(cx.listener(move |this, _, w, cx| this.open_thread(&open, w, cx)));
        if !chat.open() {
            return row;
        }
        let source = DragThread {
            space: space.id(),
            thread: id,
        };
        let shell = cx.weak_entity();
        let row = row.when(grouped, |row| {
            row.child(
                div()
                    .id(("detach-thread", id))
                    .debug_selector(move || format!("detach-thread-{i}"))
                    .role(Role::Button)
                    .aria_label("Remove from split view")
                    .tooltip(Tip::view("Remove from split view"))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(5.))
                    .size(px(24.))
                    .opacity(0.6)
                    .group_hover("thread-row", |s| s.opacity(1.))
                    .hover(|s| s.bg(rgba(0xffffff26)))
                    .child(glyph::CLOSE.draw(px(16.), white()))
                    .acts_on(id)
                    .on_click(cx.listener(|this, id, w, cx| {
                        cx.stop_propagation();
                        this.detach_thread(*id, w, cx);
                    })),
            )
        });
        self.drop_target(row, index, i, cx)
            .on_drag(source, move |_, offset, _, cx| {
                let _ = shell.update(cx, |shell, cx| {
                    shell.lifted = Some(id);
                    cx.notify();
                });
                cx.new(|_| Preview {
                    title: title.clone(),
                    offset,
                })
            })
    }
}
