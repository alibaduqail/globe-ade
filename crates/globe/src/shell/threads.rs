use super::{
    Page, Shell, Space,
    appearance::rows::List as ThreadList,
    inbox::{Entry, Shelf},
    pulls::Why,
    startup::Threads,
    status::{Mark, Twins},
    thread_groups::Row,
};
use crate::{
    chat::{
        Changed, Chat, Closing, Focused, Shelved, Summary,
        again::{BranchOff, OpenParent, Published, ReviewNext, SettleOthers},
        compare::Comparison,
        instructions::Instruct,
        launches::SiblingRuns,
        scratch::{OpenAccounts, OpenProject, StartProject},
        usage::OpenUsage,
    },
    glyph,
    history::{Listing, Record, Visibility, millis},
    press::Press,
    ui,
};
use globe_engine::engine::ThreadHandle;
use gpui::{prelude::*, *};
use std::{
    rc::Rc,
    time::{Duration, SystemTime},
};

const MINUTE: Duration = Duration::from_secs(60);
const IDLE_CHECK_MINUTES: usize = 10;
const ROW_GAP: Pixels = px(3.);

/// The parts of the thread list, from top to bottom.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Section {
    Waiting,
    Drafts,
    Running,
    /// They have finished, and the project lacks some of their work.
    Review,
    Pinned,
    Threads,
    Snoozed,
    Settled,
}

impl Section {
    const ALL: [Self; 8] = [
        Self::Waiting,
        Self::Drafts,
        Self::Running,
        Self::Review,
        Self::Pinned,
        Self::Threads,
        Self::Snoozed,
        Self::Settled,
    ];

    fn of(chat: &Summary) -> Self {
        if chat.needs_attention {
            Self::Waiting
        } else if chat.visibility.snoozed() {
            Self::Snoozed
        } else if chat.at_work {
            Self::Running
        } else if chat.settled {
            Self::Settled
        } else if chat.pinned {
            Self::Pinned
        } else if chat.drafted {
            Self::Drafts
        } else if chat.to_review() {
            Self::Review
        } else {
            Self::Threads
        }
    }

    fn name(self) -> (&'static str, &'static str) {
        match self {
            Self::Drafts => ("Drafts", "draft-threads"),
            Self::Waiting => ("Needs you", "waiting-threads"),
            Self::Running => ("Running", "running-threads"),
            Self::Review => ("To review", "review-threads"),
            Self::Pinned => ("Pinned", "pinned-threads"),
            Self::Threads => ("Threads", "other-threads"),
            Self::Snoozed => ("Snoozed", "snoozed"),
            Self::Settled => ("Settled", "settled"),
        }
    }
}

fn section_title(title: &'static str, selector: &'static str, first: bool) -> Div {
    div()
        .debug_selector(move || selector.into())
        .px(px(10.))
        .pt(px(if first { 2. } else { 8. }))
        .pb(px(4.))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(ui::SIDE_MUTED)
        .child(title)
}

/// Scrolls the sidebar so that a row, which starts at `top`, shows from the next
/// frame on.
fn bring_into_view(
    scroll: &ScrollHandle,
    top: Pixels,
    height: Pixels,
    view: Bounds<Pixels>,
    window: &mut Window,
) {
    let above = view.top() - top;
    let below = view.bottom() - (top + height);
    // A row taller than the view shows from its top.
    let by = if above > px(0.) {
        above
    } else if below < px(0.) {
        below.max(above)
    } else {
        return;
    };
    let mut offset = scroll.offset();
    offset.y += by;
    scroll.set_offset(offset);
    window.request_animation_frame();
}

/// The heading of a section that starts folded.
fn fold(
    section: Section,
    count: usize,
    open: bool,
    space: EntityId,
    cx: &Context<Shell>,
) -> Stateful<Div> {
    let (title, selector) = section.name();
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .role(Role::Button)
        .aria_label(format!("{title}, {count}"))
        .aria_expanded(open)
        .text_color(ui::SIDE_MUTED)
        .text_size(px(12.))
        .px(px(10.))
        .py(px(5.))
        .cursor_pointer()
        .hover(|s| s.text_color(white()))
        .flex()
        .items_center()
        .gap(px(2.))
        .child(
            if open { glyph::OPEN } else { glyph::CLOSED }
                .draw(px(14.), ui::SIDE_MUTED)
                // So that its lines start where the other headings do.
                .ml(px(-4.)),
        )
        .child(format!("{title} ({count})"))
        .acts_on(space)
        .on_click(cx.listener(move |this, space, _, cx| {
            if let Some(i) = this.find(*space) {
                this.spaces[i].unfold(section, !open);
                cx.notify();
            }
        }))
}

impl Space {
    /// A split has one row, named by the first pane.
    pub(super) fn rows<'a>(&'a self, cx: &'a App) -> impl Iterator<Item = Row> + 'a {
        self.threads
            .iter()
            .enumerate()
            .filter_map(move |(i, thread)| {
                let chat = thread.read(cx);
                if chat.is_side_chat() {
                    return None;
                }
                match self.project.groups.members(chat.id()) {
                    Some(group) if group.first().is_some_and(|first| first == chat.id()) => {
                        Some(Row::Group(self.indices(group, cx)))
                    }
                    Some(_) => None,
                    None => Some(Row::Thread(i)),
                }
            })
    }

    fn sections(&self, cx: &App) -> [(Section, Vec<Row>); Section::ALL.len()] {
        let mut sections = Section::ALL.map(|section| (section, Vec::new()));
        for row in self.rows(cx) {
            let group = matches!(row, Row::Group(_));
            let place = row
                .members()
                .iter()
                .filter_map(|&i| {
                    self.threads[i].read(cx).with_summary(|chat| {
                        (chat.visibility != Visibility::Archived && (group || !chat.vacant))
                            .then(|| Section::of(&chat))
                    })
                })
                .min();
            let Some(place) = place else { continue };
            sections[place as usize].1.push(row);
        }
        // The one that has waited longest is served first.
        sections[Section::Waiting as usize]
            .1
            .sort_by_cached_key(|row| {
                let since = |i: &usize| {
                    let chat = self.threads[*i].read(cx);
                    chat.with_summary(|chat| {
                        chat.needs_attention
                            .then(|| chat.asked_ms.unwrap_or(chat.used_ms))
                    })
                };
                match row {
                    Row::Thread(i) => since(i),
                    Row::Group(items) => items.iter().filter_map(since).min(),
                }
            });
        sections
    }

    /// The active threads of the sidebar from top to bottom.
    pub(super) fn listed(&self, cx: &App) -> Vec<usize> {
        let mut listed = Vec::new();
        for (section, rows) in self.sections(cx) {
            if self.unfolded(section).is_none() {
                for row in rows {
                    match row {
                        Row::Thread(i) => listed.push(i),
                        Row::Group(items) => listed.extend(items),
                    }
                }
            }
        }
        listed
    }

    /// Whether a section shows its rows, if it is one that folds.
    fn unfolded(&self, section: Section) -> Option<bool> {
        match section {
            Section::Snoozed => Some(self.show_snoozed),
            Section::Settled => Some(self.show_settled),
            _ => None,
        }
    }

    fn unfold(&mut self, section: Section, open: bool) {
        match section {
            Section::Snoozed => self.show_snoozed = open,
            Section::Settled => self.show_settled = open,
            _ => {}
        }
    }

    /// The threads that need the user, from top to bottom.
    pub(super) fn waiting(&self, cx: &App) -> Vec<usize> {
        let [(_, rows), ..] = self.sections(cx);
        let rows = rows.into_iter().flat_map(|row| match row {
            Row::Thread(i) => vec![i],
            Row::Group(items) => items,
        });
        let waits = |i: &usize| {
            self.threads[*i]
                .read(cx)
                .with_summary(|c| c.needs_attention)
        };
        rows.filter(waits).collect()
    }

    /// Threads with news that nobody has seen: what failed first, then what finished.
    pub(super) fn news(&self, cx: &App) -> Vec<(Mark, usize)> {
        let threads = self.threads.iter().enumerate();
        let news = threads.filter_map(|(i, thread)| {
            let mark = thread.read(cx).with_summary(|chat| {
                let mark = Mark::of(&chat)
                    .filter(|_| chat.unread && chat.visibility == Visibility::Visible);
                mark.filter(|mark| matches!(mark, Mark::Failed | Mark::CutOff | Mark::Done))
            });
            Some((mark?, i))
        });
        news.collect()
    }

    /// Threads whose work the project lacks, from top to bottom.
    pub(super) fn to_review(&self, cx: &App) -> Vec<usize> {
        let lacks = |i: &usize| self.threads[*i].read(cx).with_summary(|c| c.to_review());
        self.listed(cx).into_iter().filter(lacks).collect()
    }

    fn grouped(&self, chat: &Chat) -> bool {
        self.project.groups.members(chat.id()).is_some()
    }

    /// Forgets the empty new threads that nobody is looking at.
    fn drop_vacant(&mut self, cx: &mut App) {
        let selected = self.threads[self.selected].clone();
        let (kept, dropped) = std::mem::take(&mut self.threads)
            .into_iter()
            .partition::<Vec<_>, _>(|thread| {
                let chat = thread.read(cx);
                *thread == selected || !chat.vacant() || self.grouped(chat)
            });
        for thread in dropped {
            // The file can still hold a draft that was cleared a moment ago.
            thread.update(cx, |chat, _| chat.shutdown());
        }
        self.selected = kept
            .iter()
            .position(|thread| *thread == selected)
            .unwrap_or(0);
        self.threads = kept;
    }

    /// Settles the threads nobody uses, and returns whether any row moved. The
    /// one on screen and the ones the user grouped stay where they are.
    #[must_use = "redraw if the space is on screen"]
    fn settle_idle(&self, cx: &mut App) -> bool {
        let now = millis(SystemTime::now());
        let mut moved = false;
        for (i, thread) in self.threads.iter().enumerate() {
            if i != self.selected
                && !self.grouped(thread.read(cx))
                && !self.project.snoozed.contains(thread.read(cx).id())
            {
                moved |= thread.update(cx, |chat, cx| chat.settle_if_idle(now, cx));
            }
        }
        moved
    }
}

impl Shell {
    pub(super) fn contains_chat(&self, chat: &Entity<Chat>) -> bool {
        self.spaces.iter().any(|s| s.threads.contains(chat))
    }

    // Reading the shell from a detached window can make GPUI route subscribe_in
    // there. Only the main window can close the popout and take its chat back.
    fn on_main<E: 'static>(
        chat: &Entity<Chat>,
        window: &mut Window,
        cx: &mut Context<Self>,
        mut handle: impl FnMut(&mut Self, &Entity<Chat>, &E, &mut Window, &mut Context<Self>) + 'static,
    ) where
        Chat: EventEmitter<E>,
    {
        let owner = cx.weak_entity();
        window
            .subscribe(chat, cx, move |chat, event, w, cx| {
                let _ = owner.update(cx, |shell, cx| handle(shell, &chat, event, w, cx));
            })
            .detach();
    }

    pub(super) fn chat(
        &self,
        record: Record,
        project: &crate::spaces::Project,
        environment: Entity<crate::environment::Environment>,
        graph: Entity<crate::graph::Graph>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Chat> {
        // This runs for every saved thread. Listen here only to the chat itself.
        // What an open chat needs goes in `Shown`.
        let chat = cx.new(|cx| {
            let default = project.profile.model.clone();
            let mut chat = Chat::with_default(&self.engine, record, default, environment, graph);
            chat.label_project(project, cx);
            if project.instructions.is_some() {
                chat.set_instructions(project.instructions, cx);
            }
            chat
        });
        self.bind_visuals(&chat, cx);
        self.bind_side_chat(&chat, window, cx);
        cx.subscribe_in(&chat, window, Shell::review_thread_reference)
            .detach();
        cx.subscribe(&chat, |shell, chat, _: &Focused, cx| {
            if shell.popped(&chat) {
                return;
            }
            let space = &mut shell.spaces[shell.active];
            if space.page != Page::Chat || space.threads[space.selected] == chat {
                return;
            }
            if let Some(index) = space
                .panes(cx)
                .into_iter()
                .find(|i| space.threads[*i] == chat)
            {
                space.selected = index;
                space.project.last_thread = Some(space.threads[index].read(cx).id().to_owned());
                shell.save();
                shell.watch_selected(cx);
                cx.notify();
            }
        })
        .detach();
        Self::on_main(
            &chat,
            window,
            cx,
            |shell, chat, _: &crate::chat::MoveWindow, w, cx| {
                shell.toggle_popout(chat.clone(), w, cx);
            },
        );
        cx.subscribe_in(&chat, window, Self::edit_here).detach();
        cx.subscribe_in(&chat, window, Self::choose_topic).detach();
        Self::on_main(&chat, window, cx, |shell, chat, _: &Changed, window, cx| {
            let chat_state = chat.read(cx).summary();
            if !chat_state.open() {
                shell.restore_popout(chat.entity_id(), true, window, cx);
                shell.remove_closed_member(chat, window, cx);
            }
            let space = &mut shell.spaces[shell.active];
            if space.threads[space.selected] == *chat {
                let last = Some(chat.read(cx).id().to_owned());
                // A new thread was selected before there was anything to return to.
                if chat_state.open() && !chat_state.vacant && space.project.last_thread != last {
                    space.project.last_thread = last;
                    shell.save();
                }
            }
            // Whoever gave it another time has decided about it, whatever comes after.
            if chat_state.goes_on_ms.is_some() {
                let id = chat.entity_id();
                shell.stayed.retain(|(stayed, _)| *stayed != id);
            }
            shell.mark_read(window, cx);
            shell.watch_selected(cx);
            cx.notify();
        });
        cx.subscribe(&chat, |shell, chat, _: &Closing, cx| {
            shell.offer_thread(&chat, cx);
        })
        .detach();
        cx.subscribe_in(&chat, window, |shell, chat, _: &Shelved, window, cx| {
            shell.leave_shelved(chat, window, cx);
        })
        .detach();
        cx.subscribe_in(&chat, window, |shell, _, _: &OpenProject, window, cx| {
            shell.choose_folder(window, cx);
        })
        .detach();
        cx.subscribe_in(&chat, window, |shell, _, _: &StartProject, window, cx| {
            shell.welcome_step(super::welcome::Step::New, window, cx);
        })
        .detach();
        cx.subscribe_in(&chat, window, |shell, _, _: &OpenAccounts, window, cx| {
            shell.open_settings(window, cx);
            shell.select_panel(super::Panel::Subscriptions, window, cx);
        })
        .detach();
        cx.subscribe_in(
            &chat,
            window,
            |shell, chat, point: &BranchOff, window, cx| {
                shell.branch_off(chat, *point, window, cx);
            },
        )
        .detach();
        cx.subscribe_in(
            &chat,
            window,
            |shell, source, runs: &SiblingRuns, window, cx| {
                if let Some(space) = shell.spaces.iter().position(|s| s.threads.contains(source)) {
                    for (model, record) in runs.records() {
                        let chat = shell.list_first(space, record, window, cx);
                        chat.update(cx, |chat, cx| runs.submit_sibling(chat, model, window, cx));
                    }
                }
            },
        )
        .detach();
        cx.subscribe_in(&chat, window, |shell, chat, pair: &Comparison, w, cx| {
            shell.compare_models(chat, pair, w, cx);
        })
        .detach();
        cx.subscribe_in(&chat, window, |shell, chat, _: &OpenParent, window, cx| {
            shell.open_parent(chat, window, cx);
        })
        .detach();
        cx.subscribe(&chat, |shell, _, _: &Published, cx| {
            shell.look_for_pulls(Why::Published, cx)
        })
        .detach();
        cx.subscribe_in(&chat, window, |shell, _, _: &ReviewNext, w, cx| {
            if let Some(next) = shell.next_to_review(cx) {
                shell.open_thread(&next, w, cx);
            }
        })
        .detach();
        cx.subscribe(&chat, |shell, _, SettleOthers(ids), cx| {
            shell.settle_all(ids, cx);
        })
        .detach();
        cx.subscribe_in(&chat, window, |shell, _, _: &OpenUsage, window, cx| {
            shell.open_panel(super::Panel::Usage, window, cx);
        })
        .detach();
        cx.subscribe(&chat, |shell, chat, Instruct(answer), cx| {
            let space = shell.spaces.iter().position(|s| s.threads.contains(&chat));
            if let Some(space) = space {
                shell.set_instructions(space, Some(*answer), cx);
            }
        })
        .detach();
        // A streaming reply notifies the chat all the time. The sidebar only
        // draws again for what it shows.
        let mut shown = chat.read(cx).summary().into_owned();
        cx.observe_in(&chat, window, move |shell, chat, window, cx| {
            let summary = chat.read(cx).summary();
            if shown != summary {
                shell.wake_inbox(&chat, &summary, cx);
                shell.tell(&chat, &shown, &summary, window, cx);
                // The agent can have pushed, or made the pull request itself. The engine
                // finds out a moment later that it is on another branch.
                let ended = shown.at_work && !summary.at_work;
                if ended || shown.branch != summary.branch {
                    shell.look_for_pulls(Why::Reply, cx);
                }
                shown = summary;
                cx.notify();
            }
        })
        .detach();
        chat
    }

    /// Lists a thread that another client started, above the others and
    /// without leaving what is on screen.
    pub(super) fn show_created(
        &mut self,
        thread: &ThreadHandle,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let record = thread.record();
        let project = &record.project;
        let Some(i) = self.spaces.iter().position(|s| s.project.root == *project) else {
            return;
        };
        let space = &self.spaces[i];
        if space
            .threads
            .iter()
            .any(|chat| chat.read(cx).id() == record.id)
        {
            return;
        }
        // The engine has it already, so the chat takes it from there.
        self.list_first(i, record, window, cx);
        self.open_wanted(window, cx);
    }

    /// Puts a thread above the others of its space.
    pub(super) fn list_first(
        &mut self,
        space: usize,
        record: Record,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Chat> {
        let from = &self.spaces[space];
        let (environment, graph) = (from.environment.clone(), from.graph.clone());
        let chat = self.chat(record, &from.project, environment, graph, window, cx);
        self.spaces[space].threads.insert(0, chat.clone());
        self.spaces[space].selected += 1;
        cx.notify();
        chat
    }

    pub(super) fn load_threads(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(archive) = self.engine.archive() else {
            return;
        };
        let project = &self.spaces[index].project;
        let reply = archive.load(project.root.clone(), project.last_thread.clone());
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

    pub(super) fn list_threads(
        &mut self,
        i: usize,
        result: Result<Listing, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = &self.spaces[i].project.root;
        let mut listing = match result {
            Ok(listing) => listing,
            Err(error) => {
                self.unread.unlisted.insert(root.clone(), error);
                cx.notify();
                return;
            }
        };
        if self.unread.unlisted.remove(root).is_some() {
            cx.notify();
        }
        // Engine::adopt reuses a live UUID. An old import in a different
        // project can have that UUID too. Never attach its row to the other chat.
        let before = listing.records.len();
        listing.records.retain(|record| {
            self.engine.thread(&record.id).is_none_or(|existing| {
                existing.read(|thread| thread.record().project == record.project)
            })
        });
        listing.unreadable += before - listing.records.len();
        if self.unread.threads(root, &listing) && i == self.active {
            cx.notify();
        }
        if self.spaces[i].origin == super::Origin::Scratch
            && listing.records.is_empty()
            && listing.unreadable == 0
            && self.scratch_draft.is_none()
        {
            self.scratch_draft = Some(self.spaces[i].id());
        }
        let records = listing.records;
        let space = &self.spaces[i];
        let records: Vec<_> = records
            .into_iter()
            .filter(|record| {
                let known = |chat: &Entity<Chat>| chat.read(cx).id() == record.id;
                // Earlier versions kept an empty thread for every model tried.
                let kept = !record.vacant() || space.project.groups.members(&record.id).is_some();
                kept && !space.threads.iter().any(known)
            })
            .collect();
        if records.is_empty() {
            self.engine.loaded(&space.project.root);
            return;
        }
        // A space nobody has opened since this was recorded counts as used when
        // one of its threads was.
        let used = records.iter().map(|record| record.updated_ms).max();
        let width = self.sidebar_size(window).width;
        let shown = self.shown_spaces(width, cx);
        let project = &mut self.spaces[i].project;
        project.used_ms = project.used_ms.max(used.unwrap_or_default());
        let switched = shown != self.shown_spaces(width, cx);
        let project = &self.spaces[i].project;
        let last = project.last_thread.as_deref();
        let shows = |r: &Record| {
            r.visibility == Visibility::Visible
                && r.side_chat_parent().is_none()
                && !r.settled
                && (!r.bare() || project.groups.members(&r.id).is_some())
        };
        let newest = records
            .iter()
            .position(|r| shows(r) && Some(r.id.as_str()) == last)
            .or_else(|| records.iter().position(shows));
        let project = &self.spaces[i].project;
        let chats = records
            .into_iter()
            .map(|record| {
                let environment = self.spaces[i].environment.clone();
                let graph = self.spaces[i].graph.clone();
                self.chat(record, project, environment, graph, window, cx)
            })
            .collect::<Vec<_>>();
        self.engine.loaded(&self.spaces[i].project.root);
        if self.spaces[i].wake_loaded(&chats, cx) {
            self.save();
        }
        // Both cross-project lists can show background threads.
        let redraw = switched
            || i == self.active
            || (self.all_projects() || self.in_inbox())
                && self.panel.is_none()
                && self.finder.is_none()
                && self.welcome.is_none()
                && (!self.sidebar_collapsed || self.peek.is_some())
            || self.slide.as_ref().is_some_and(|slide| slide.from == i);
        let space = &mut self.spaces[i];
        if let Some(newest) = newest
            && space.restore_latest
            && space.threads.len() == 1
            && space.threads[0].read(cx).untouched()
        {
            for placeholder in std::mem::replace(&mut space.threads, chats) {
                placeholder.update(cx, |chat, _| chat.shutdown());
            }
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
        let _ = self.spaces[i].settle_idle(cx);
        self.open_wanted(window, cx);
        self.cover_all(cx);
        if redraw {
            cx.notify();
        }
    }

    pub(super) fn select_thread(
        &mut self,
        id: EntityId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(chat) = self.spaces[self.active]
            .threads
            .iter()
            .find(|chat| chat.entity_id() == id)
            && self.reveal_popout(chat, cx)
        {
            return;
        }
        let from = self.open_now();
        if from.entity_id() != id {
            self.last = Some(from);
        }
        let space = &mut self.spaces[self.active];
        let Some(index) = space.threads.iter().position(|t| t.entity_id() == id) else {
            return;
        };
        space.restore_latest = false;
        space.choose_subagent_panel(index, window, cx);
        space.selected = index;
        space.drop_vacant(cx);
        // `show` redraws below.
        let _ = space.settle_idle(cx);
        space.reveal_selected(cx);
        let id = space.threads[space.selected].read(cx).id().to_owned();
        space.project.last_thread = Some(id);
        self.save();
        self.watch_selected(cx);
        self.show(Page::Chat, window, cx);
    }

    pub(super) fn new_in_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
        if space.origin == super::Origin::Scratch {
            return self.new_scratch(window, cx);
        }
        let current = &space.threads[space.selected];
        // A shortcut can arrive while the panel is open. The model just picked in it stays.
        current.update(cx, |chat, cx| chat.close_picker(cx));
        let chat = current.read(cx);
        if chat.can_reuse() && !space.grouped(chat) {
            self.select_thread(current.entity_id(), window, cx);
            return;
        }
        let chat = self.chat(
            space.project.new_thread(),
            &space.project,
            space.environment.clone(),
            space.graph.clone(),
            window,
            cx,
        );
        let id = chat.entity_id();
        self.spaces[self.active].threads.insert(0, chat);
        self.spaces[self.active].selected += 1;
        self.select_thread(id, window, cx);
    }

    /// Keep a background project ready to open without taking the keyboard away
    /// from the current composer.
    fn leave_shelved(&mut self, chat: &Entity<Chat>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self
            .spaces
            .iter()
            .position(|space| space.threads[space.selected] == *chat)
        else {
            return;
        };
        let space = &self.spaces[index];
        let sections = space.sections(cx);
        let rows = &sections[Section::Threads as usize].1;
        let below = rows.iter().find(|row| row.first() > space.selected);
        let next = below.or(rows.last()).map(Row::first);
        if index == self.active && space.page == Page::Chat {
            match next {
                Some(i) => self.select_thread(space.threads[i].entity_id(), window, cx),
                None => self.new_in_project(window, cx),
            }
            return;
        }
        // A settled thread can still be opened normally.
        if chat.read(cx).summary().visibility == Visibility::Visible {
            return;
        }
        let selected = match next {
            Some(i) => i,
            None => {
                let replacement = self.chat(
                    space.project.new_thread(),
                    &space.project,
                    space.environment.clone(),
                    space.graph.clone(),
                    window,
                    cx,
                );
                self.spaces[index].threads.insert(0, replacement);
                0
            }
        };
        let space = &mut self.spaces[index];
        space.selected = selected;
        space.project.last_thread = Some(space.threads[selected].read(cx).id().to_owned());
        space.restore_latest = false;
        self.save();
        cx.notify();
    }

    pub(super) fn settle_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.spaces[self.active].page == Page::Chat && !self.just_took(cx) {
            self.focused_chat(window, cx)
                .update(cx, |chat, cx| chat.toggle_settled(cx));
        }
    }

    /// Globe can stay open for weeks, so launching is not the only time to look.
    pub(super) fn settle_idle_threads(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            for minute in (1..=IDLE_CHECK_MINUTES).cycle() {
                cx.background_executor().timer(MINUTE).await;
                let result = this.update(cx, |shell, cx| {
                    if minute == IDLE_CHECK_MINUTES {
                        shell.settle_every_idle(cx);
                    } else if shell.panel.is_none()
                        && shell.welcome.is_none()
                        && (!shell.sidebar_collapsed || shell.peek.is_some())
                    {
                        // Refresh relative times without redrawing the rest of the window.
                        let column = shell.spaces[shell.active].column.entity_id();
                        gpui::App::notify(cx, column);
                    }
                });
                if result.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn settle_every_idle(&mut self, cx: &mut Context<Self>) {
        for space in &self.spaces {
            let _ = space.settle_idle(cx);
        }
        // The rows say how long ago each thread was used.
        cx.notify();
    }

    /// An empty new thread has no row of its own, so the button stands for it.
    pub(super) fn on_new_thread(&self, index: usize, cx: &App) -> bool {
        let space = &self.spaces[index];
        let chat = space.threads[space.selected].read(cx);
        space.page == Page::Chat && chat.summary().vacant && !space.grouped(chat)
    }

    /// Marks the replies on screen as seen, if anybody is looking.
    pub(super) fn mark_read(&self, window: &Window, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
        let looking = window.is_window_active() && self.welcome.is_none() && self.editor.is_none();
        let thread = &space.threads[space.selected];
        // A split can scroll even its selected pane out of view. Its panes
        // mark their own replies read when they are painted.
        if looking
            && self.panel.is_none()
            && space.page == Page::Chat
            && !self.popped(thread)
            && !space.grouped(thread.read(cx))
            && space.side_chat_panes(cx).is_none()
        {
            thread.update(cx, Chat::mark_read);
        }
    }

    pub(super) fn thread_list(&self, index: usize, cx: &mut Context<Self>) -> Div {
        if self.all_projects() {
            return self.inbox_list(cx);
        }
        let space = &self.spaces[index];
        let mut list = div().flex().flex_col().gap(ROW_GAP).pb(px(10.));
        let mut first = true;
        let details = Rc::new(ThreadList::new(self, Some(index), space.twins(cx), cx));
        for (section, mut rows) in space.sections(cx) {
            if rows.is_empty() {
                continue;
            }
            if let Some(open) = space.unfolded(section) {
                list = list.child(fold(section, rows.len(), open, space.id(), cx));
                if !open {
                    // The open thread keeps its row, so the list shows where you are.
                    rows.retain(|row| space.page == Page::Chat && row.first() == space.selected);
                }
            } else if section != Section::Threads || !first {
                let (title, id) = section.name();
                list = list.child(section_title(title, id, first));
            }
            first = false;
            if rows.is_empty() {
                continue;
            }
            let rows = rows
                .into_iter()
                .map(|row| Entry {
                    project: index,
                    row,
                })
                .collect();
            list = list.child(self.thread_rows(index, rows, details.clone(), cx));
        }
        list
    }

    pub(super) fn thread_scroll_handle(&self, index: usize) -> &ScrollHandle {
        if self.all_projects() {
            &self.inbox.scroll
        } else {
            &self.spaces[index].list_scroll
        }
    }

    fn inbox_list(&self, cx: &Context<Self>) -> Div {
        let mut list = div().flex().flex_col().min_h_full().gap(ROW_GAP).pb(px(6.));
        let mut bottom = false;
        let mut first = true;
        // The project and branch lines distinguish otherwise similar global rows.
        let details = Rc::new(ThreadList::new(self, None, Twins::new(), cx));
        for (shelf, mut rows) in self.inbox_rows(cx) {
            if rows.is_empty() {
                if shelf == Shelf::Settled && !first {
                    list = list.child(
                        div()
                            .debug_selector(|| "settled-empty".into())
                            .when(!bottom, |s| s.mt_auto())
                            .flex()
                            .items_center()
                            .px(px(10.))
                            .h(px(30.))
                            .text_size(ui::pt(12.))
                            .text_color(ui::SIDE_MUTED)
                            .child("Settled")
                            .child(div().flex_1())
                            .child("0")
                            .child(glyph::CLOSED.draw(px(14.), ui::SIDE_MUTED).ml(px(5.))),
                    );
                }
                continue;
            }
            let (title, id, open) = match shelf {
                Shelf::Attention => ("Needs you", "waiting-threads", None),
                Shelf::Pinned => ("Pinned", "pinned-threads", None),
                Shelf::Active => ("Active", "other-threads", None),
                Shelf::Working => ("Working", "running-threads", Some(self.inbox.show_working)),
                Shelf::Snoozed => ("Snoozed", "snoozed", Some(self.inbox.show_snoozed)),
                Shelf::Settled => ("Settled", "settled", Some(self.inbox.show_settled)),
            };
            if let Some(open) = open {
                let count = rows.len();
                let command = if open { "Collapse" } else { "Expand" };
                let toggle = ui::button(id, format!("{command} {title}, {count}"))
                    .when(!bottom, |s| s.mt_auto())
                    .quiet()
                    .w_full()
                    .px(px(10.))
                    .gap(px(5.))
                    .text_color(ui::SIDE_MUTED)
                    .text_size(ui::pt(12.))
                    .child(title)
                    .child(div().flex_1())
                    .child(count.to_string())
                    .child(
                        if open { glyph::OPEN } else { glyph::CLOSED }
                            .draw(px(14.), ui::SIDE_MUTED),
                    )
                    .acts_on((id, if open { "fold" } else { "expand" }))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        match shelf {
                            Shelf::Working => this.inbox.show_working = !open,
                            Shelf::Snoozed => this.inbox.show_snoozed = !open,
                            Shelf::Settled => this.inbox.show_settled = !open,
                            _ => return,
                        }
                        cx.notify();
                    }));
                list = list.child(toggle);
                bottom = true;
                if !open {
                    let active = &self.spaces[self.active];
                    rows.retain(|entry| {
                        entry.project == self.active
                            && active.page == Page::Chat
                            && entry.row.members().contains(&active.selected)
                    });
                }
            } else if shelf != Shelf::Active || !first {
                list = list.child(section_title(title, id, first));
            }
            first = false;
            if !rows.is_empty() {
                list = list.child(self.thread_rows(self.active, rows, details.clone(), cx));
            }
        }
        list
    }

    /// Leaves room for every row, and builds the ones in view.
    fn thread_rows(
        &self,
        index: usize,
        rows: Vec<Entry>,
        details: Rc<ThreadList>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let shell = cx.entity();
        let total = rows.iter().fold(-ROW_GAP, |sum, entry| {
            sum + entry.row.height(entry.project, &details) + ROW_GAP
        });
        let space = &self.spaces[index];
        let reveal = space.reveal.then_some(space.selected);
        let scroll = self.thread_scroll_handle(index).clone();
        canvas(
            move |bounds, window, cx| {
                let view = window.content_mask().bounds;
                let mut top = bounds.top();
                let mut drawn = Vec::new();
                for Entry { project, row } in rows {
                    let height = row.height(project, &details);
                    let origin = point(bounds.left(), top);
                    top += height + ROW_GAP;
                    if index == project && reveal.is_some_and(|i| row.members().contains(&i)) {
                        shell.update(cx, |shell, _| shell.spaces[index].reveal = false);
                        bring_into_view(&scroll, origin.y, height, view, window);
                    }
                    if origin.y + height <= view.top() || origin.y >= view.bottom() {
                        continue;
                    }
                    let mut row = shell.update(cx, |shell, cx| match row {
                        Row::Thread(i) => {
                            let row = shell.thread_row(project, i, false, &details, cx);
                            row.into_any_element()
                        }
                        Row::Group(items) => shell
                            .group_row(project, &items, &details, cx)
                            .into_any_element(),
                    });
                    let room = size(bounds.size.width, height).map(AvailableSpace::Definite);
                    if cfg!(test) {
                        let drawn = row.layout_as_root(room, window, cx).height;
                        assert_eq!(drawn, height, "`Row::height` must match the row");
                    }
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
