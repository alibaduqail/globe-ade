//! Choose a project to filter the sidebar or to start a conversation.
use super::{NewScratch, Origin, Shell, inbox::Scope, shortcuts};
use crate::{
    press::{Fixed, Press},
    search::{self, Key},
    ui::{self, Tip},
};
use gpui::{prelude::*, *};
use gpui_component::input::{
    Enter, Escape, IndentInline, Input, InputEvent, InputState, MoveDown, MoveUp, OutdentInline,
};
use std::cmp::Reverse;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Purpose {
    Filter,
    Start,
}

#[derive(Clone, Copy)]
enum Choice {
    All,
    Project(EntityId),
    Scratch,
}

pub(super) struct Finder {
    purpose: Purpose,
    restore_hidden: bool,
    search: Entity<InputState>,
    /// Fixed while the list is open, so that a row can't move under the
    /// pointer when an agent finishes. A space goes by the id of its graph.
    order: Vec<EntityId>,
    cursor: usize,
    scroll: UniformListScrollHandle,
}

impl Shell {
    pub(super) fn open_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.is_some() {
            return self.close_finder(window, cx);
        }
        self.choose_project(Purpose::Filter, window, cx);
    }

    pub(super) fn clear_project_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.inbox.scope = Scope::All;
        self.slide = None;
        self.spaces[self.active].reveal = true;
        self.focus_page(window, cx);
        cx.notify();
    }

    pub(super) fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.all_projects() || self.project_indices().next().is_none() {
            return self.new_in_project(window, cx);
        }
        self.choose_project(Purpose::Start, window, cx);
    }

    fn choose_project(&mut self, purpose: Purpose, window: &mut Window, cx: &mut Context<Self>) {
        self.slide = None;
        let restore_hidden = self.sidebar_collapsed
            && (self.peek.is_none()
                || self
                    .finder
                    .as_ref()
                    .is_some_and(|finder| finder.restore_hidden));
        if restore_hidden {
            self.set_peek(true, cx);
        }
        let mut order: Vec<_> = self.project_indices().collect();
        order.sort_by_cached_key(|&i| {
            let space = &self.spaces[i];
            let mark = space.tally(cx).first();
            let used = Reverse(space.project.used_ms);
            (i != self.active, mark.is_none(), mark, used)
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Find a project"));
        cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && let Some(finder) = &mut this.finder
            {
                finder.cursor = usize::from(
                    finder.purpose == Purpose::Filter
                        && this.inbox.scope == Scope::Project
                        && this.spaces.len() > 1
                        && search.read(cx).value().is_empty(),
                );
                finder.scroll.scroll_to_item(0, ScrollStrategy::Top);
                cx.notify();
            }
        })
        .detach();
        search.focus_handle(cx).focus(window, cx);
        self.finder = Some(Finder {
            purpose,
            restore_hidden,
            search,
            order: order.into_iter().map(|i| self.spaces[i].id()).collect(),
            cursor: usize::from(
                purpose == Purpose::Filter
                    && self.inbox.scope == Scope::Project
                    && self.spaces.len() > 1,
            ),
            scroll: UniformListScrollHandle::new(),
        });
        cx.notify();
    }

    pub(super) fn close_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(finder) = self.finder.take() {
            if finder.restore_hidden {
                self.set_peek(false, cx);
            }
            self.focus_page(window, cx);
            cx.notify();
        }
    }

    fn found(&self, finder: &Finder, cx: &App) -> Vec<Choice> {
        let words = finder.search.read(cx).value();
        let query = Key::new(&words);
        let all = finder.purpose == Purpose::Filter && self.spaces.len() > 1 && words.is_empty();
        let mut matches: Vec<_> = finder
            .order
            .iter()
            .filter_map(|id| self.find(*id))
            .filter(|&i| {
                let project = &self.spaces[i].project;
                let folder = project.root.to_string_lossy();
                let texts = [&Key::new(&project.name()), &Key::new(&folder)];
                search::matches(&query, &texts)
            })
            .map(|i| Choice::Project(self.spaces[i].id()))
            .collect();
        if search::matches(&query, &[&Key::new("No project"), &Key::new("scratch")]) {
            let after_current =
                self.spaces[self.active].origin != Origin::Scratch && !matches.is_empty();
            let position = match finder.purpose {
                Purpose::Filter => matches.len(),
                Purpose::Start => usize::from(after_current),
            };
            matches.insert(position, Choice::Scratch);
        }
        if all {
            matches.insert(0, Choice::All);
        }
        matches
    }

    fn step_finder(&mut self, forward: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let Some(finder) = &self.finder else { return };
        let count = self.found(finder, cx).len();
        if let Some(finder) = &mut self.finder
            && count > 0
        {
            finder.cursor = (finder.cursor + if forward { 1 } else { count - 1 }) % count;
            finder
                .scroll
                .scroll_to_item(finder.cursor, ScrollStrategy::Nearest);
            cx.notify();
        }
    }

    fn pick_space(&mut self, choice: Choice, window: &mut Window, cx: &mut Context<Self>) {
        let Some(finder) = self.finder.take() else {
            return;
        };
        if finder.restore_hidden {
            self.set_peek(false, cx);
        }
        match (finder.purpose, choice) {
            (_, Choice::Scratch) => self.new_scratch(window, cx),
            (_, Choice::All) => self.clear_project_filter(window, cx),
            (Purpose::Filter, Choice::Project(project)) => {
                if let Some(i) = self.find(project) {
                    self.inbox.scope = Scope::Project;
                    if self.active == i {
                        self.focus_page(window, cx);
                    } else {
                        self.switch(i, window, cx);
                    }
                }
            }
            (Purpose::Start, Choice::Project(project)) => {
                if let Some(i) = self.find(project) {
                    let from = self.open_now();
                    let changed = self.change_project(i, cx).is_some();
                    self.new_in_project(window, cx);
                    if changed {
                        self.last = Some(from);
                    }
                }
            }
        }
        cx.notify();
    }

    pub(super) fn finder_view(&self, finder: &Finder, cx: &mut Context<Self>) -> Div {
        let found = self.found(finder, cx);
        let purpose = finder.purpose;
        let cursor = finder.cursor.min(found.len().saturating_sub(1));
        let chosen = found.get(cursor).copied();
        let count = found.len();
        let shell = cx.entity();
        let rows = uniform_list("project-options", count, move |range, _, cx| {
            shell.update(cx, |this, cx| {
                range
                    .map(|at| {
                        let choice = found[at];
                        match choice {
                            Choice::Project(id) => {
                                return this
                                    .find(id)
                                    .map(|i| this.finder_row(i, at == cursor, cx))
                                    .unwrap_or_else(|| {
                                        div().id(("removed-project", id)).h(px(34.))
                                    });
                            }
                            Choice::All => entry("all-projects", "All projects"),
                            Choice::Scratch => entry("no-project", "No project")
                                .tooltip(Tip::view("Start a thread in its own scratch folder"))
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .child(shortcuts::label(&NewScratch, cx)),
                                ),
                        }
                        .role(Role::ListBoxOption)
                        .h(px(34.))
                        .aria_selected(at == cursor)
                        .when(at == cursor, |row| row.bg(ui::SIDE_SELECTED))
                        .acts_on(Fixed)
                        .on_click(cx.listener(
                            move |this, _, window, cx| this.pick_space(choice, window, cx),
                        ))
                    })
                    .collect()
            })
        })
        .track_scroll(&finder.scroll)
        .size_full();
        div()
            .debug_selector(|| "finder".into())
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step_finder(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step_finder(false, cx)))
            // Tab would take the focus out of the list and leave it open.
            .capture_action(cx.listener(|this, _: &IndentInline, _, cx| this.step_finder(true, cx)))
            .capture_action(
                cx.listener(|this, _: &OutdentInline, _, cx| this.step_finder(false, cx)),
            )
            .capture_action(cx.listener(|this, _: &Escape, window, cx| {
                cx.stop_propagation();
                this.close_finder(window, cx);
            }))
            .capture_action(cx.listener(move |this, _: &Enter, window, cx| {
                cx.stop_propagation();
                if let Some(id) = chosen {
                    this.pick_space(id, window, cx);
                }
            }))
            .when(finder.purpose == Purpose::Start, |view| {
                view.child(
                    div()
                        .debug_selector(|| "new-thread-project".into())
                        .px(px(8.))
                        .text_size(ui::pt(13.))
                        .text_color(ui::STRONG)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("New thread in…"),
                )
            })
            .child(Input::new(&finder.search).aria_label("Find a project"))
            .child(
                div()
                    .id("finder-results")
                    .role(Role::ListBox)
                    .aria_label("Projects")
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .when(count == 0, |s| {
                        s.child(
                            div()
                                .px(px(10.))
                                .text_size(px(13.))
                                .text_color(ui::SIDE_MUTED)
                                .child("No projects match"),
                        )
                    })
                    .when(count > 0, |s| s.child(rows)),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(6.))
                    .border_t_1()
                    .border_color(rgba(0xffffff1c))
                    .child(
                        entry("new-project", "New project…")
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_finder(window, cx);
                                this.welcome_step(super::welcome::Step::New, window, cx);
                            })),
                    )
                    .child(
                        entry("clone-repository", "Clone repository…")
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_finder(window, cx);
                                this.open_clone(window, cx);
                            })),
                    )
                    .child(
                        entry("open-folder", "Open folder…")
                            .acts_on(match purpose {
                                Purpose::Start => "start",
                                Purpose::Filter => "filter",
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.close_finder(window, cx);
                                this.pick_folder(Some(purpose), window, cx);
                            })),
                    )
                    .when(self.can_choose_worktree(cx), |s| {
                        s.child(
                            entry("open-worktree", "Open existing worktree…")
                                .tooltip(Tip::view(format!(
                                    "Git worktrees for {}",
                                    self.spaces[self.active].project.name()
                                )))
                                .acts_on(self.spaces[self.active].id())
                                .on_click(cx.listener(move |this, id, window, cx| {
                                    if this.spaces[this.active].id() == *id {
                                        this.close_finder(window, cx);
                                        this.choose_worktree(purpose, window, cx);
                                    }
                                })),
                        )
                    })
                    .when(self.spaces[self.active].origin != Origin::Scratch, |s| {
                        s.child(
                            entry("profile", "Edit project…")
                                .acts_on(self.spaces[self.active].id())
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.open_profile(window, cx)
                                    }),
                                ),
                        )
                    }),
            )
    }

    fn finder_row(&self, i: usize, chosen: bool, cx: &Context<Self>) -> Stateful<Div> {
        crate::work::drew(crate::work::Part::SpaceRow);
        let space = &self.spaces[i];
        let id = space.id();
        let active = self.active == i;
        let tally = self.space_tally(i, cx);
        let folder = ui::path(&space.project.root);
        let mut label = format!("{}, {folder}", space.project.name());
        if tally.first().is_some() {
            label.push_str(&format!(", {}", tally.words()));
        }
        div()
            .id(("finder-space", id))
            .debug_selector(move || format!("finder-{i}"))
            .role(Role::ListBoxOption)
            .aria_label(label)
            .tooltip(Tip::view(folder))
            .aria_selected(chosen)
            .h(px(34.))
            .px(px(10.))
            .flex()
            .items_center()
            .gap(px(9.))
            .rounded(px(8.))
            .cursor_pointer()
            .when(chosen, |s| s.bg(ui::SIDE_SELECTED))
            .when(!chosen, |s| s.hover(|s| s.bg(ui::SIDE_HOVER)))
            .child(space.project.monogram(20.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(active, |s| s.font_weight(FontWeight::SEMIBOLD))
                    .child(space.project.name()),
            )
            .children(tally.badge(cx))
            .acts_on(id)
            .on_click(
                cx.listener(|this, id, window, cx| {
                    this.pick_space(Choice::Project(*id), window, cx)
                }),
            )
    }
}

fn entry(id: &'static str, title: &'static str) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(title)
        .h(px(32.))
        .px(px(10.))
        .flex()
        .items_center()
        .rounded(px(8.))
        .text_size(px(13.))
        .text_color(ui::SIDE_MUTED)
        .cursor_pointer()
        .hover(|s| s.bg(ui::SIDE_HOVER).text_color(white()))
        .child(title)
}
