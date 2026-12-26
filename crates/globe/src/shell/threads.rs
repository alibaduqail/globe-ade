use super::{
    Page, Shell, Space,
    pulls::Why,
    startup::Threads,
    status::{Mark, Twins},
    thread_groups::Row,
};
use crate::{
    chat::{
        Changed, Chat, Closing, Focused, Home, Settled, Summary,
        again::{BranchOff, OpenParent, Published, ReviewNext, SettleOthers},
        instructions::Instruct,
        scratch::{OpenAccounts, OpenProject, StartProject},
        threads::{FoundRepository, ToggleThreads},
        usage::OpenUsage,
    },
    glyph,
    history::{Listing, Record, millis},
    press::Press,
    ui,
};
use globe_engine::engine::ThreadHandle;
use gpui::{prelude::*, *};
use std::{
    rc::Rc,
    time::{Duration, SystemTime},
};

/// Also how far behind the ages in the sidebar can be.
const IDLE_CHECK: Duration = Duration::from_secs(10 * 60);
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
    Settled,
}

impl Section {
    const ALL: [Self; 7] = [
        Self::Waiting,
        Self::Drafts,
        Self::Running,
        Self::Review,
        Self::Pinned,
        Self::Threads,
        Self::Settled,
    ];

    fn of(chat: &Summary) -> Self {
        if chat.needs_attention {
            Self::Waiting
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
            Self::Settled => ("Settled", "settled"),
        }
    }
}

fn heading(section: Section, first: bool) -> Div {
    let (title, selector) = section.name();
    div()
        .debug_selector(move || selector.into())
        .px(px(10.))
        .pt(px(if first { 2. } else { 8. }))
        .pb(px(4.))
        .text_size(px(12.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgba(0xffffffc8))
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
    /// Whether the board leads to this chat, so that lists leave it out. They
    /// show the one of an earlier main agent, which nothing else leads to.
    pub(super) fn hides(&self, chat: &Chat, cx: &App) -> bool {
        chat.on_board() && !self.board.read(cx).replaced(chat.id())
    }

    /// The sidebar rows by section. Groups share one row, and an empty new
    /// thread has none.
    fn sections(&self, cx: &App) -> [(Section, Vec<Row>); Section::ALL.len()] {
        let mut sections = Section::ALL.map(|section| (section, Vec::new()));
        for (i, thread) in self.threads.iter().enumerate() {
            let chat = thread.read(cx);
            if self.hides(chat, cx) {
                continue;
            }
            let (place, row) = match self.project.groups.members(chat.id()) {
                Some(group) if group.first().is_none_or(|first| first != chat.id()) => continue,
                // A group goes where its most urgent thread belongs.
                Some(group) => {
                    let items = self.indices(group, cx);
                    let of = |i: &usize| {
                        let chat = self.threads[*i].read(cx);
                        chat.with_summary(|chat| Section::of(&chat))
                    };
                    let place = items.iter().map(of).min();
                    (place.unwrap_or(Section::Threads), Row::Group(items))
                }
                None => {
                    let place =
                        chat.with_summary(|chat| (!chat.vacant).then(|| Section::of(&chat)));
                    let Some(place) = place else {
                        continue;
                    };
                    (place, Row::Thread(i))
                }
            };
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

    /// The threads of the sidebar from top to bottom, without the settled
    /// ones.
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
        (section == Section::Settled).then_some(self.show_settled)
    }

    fn unfold(&mut self, section: Section, open: bool) {
        if section == Section::Settled {
            self.show_settled = open;
        }
    }

    /// The threads that need the user, from top to bottom. Last are those of
    /// agents, which only the board leads to.
    pub(super) fn waiting(&self, cx: &App) -> Vec<usize> {
        let [(_, rows), ..] = self.sections(cx);
        let rows = rows.into_iter().flat_map(|row| match row {
            Row::Thread(i) => vec![i],
            Row::Group(items) => items,
        });
        let agents = 0..self.threads.len();
        let agents = agents.filter(|&i| self.hides(self.threads[i].read(cx), cx));
        let waits = |i: &usize| {
            self.threads[*i]
                .read(cx)
                .with_summary(|c| c.needs_attention)
        };
        rows.chain(agents).filter(waits).collect()
    }

    /// Threads with news that nobody has seen: what failed first, then what finished.
    pub(super) fn news(&self, cx: &App) -> Vec<(Mark, usize)> {
        let threads = self.threads.iter().enumerate();
        let news = threads.filter_map(|(i, thread)| {
            let mark = thread.read(cx).with_summary(|chat| {
                let mark = Mark::of(&chat).filter(|_| chat.unread);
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
                *thread == selected
                    || !chat.summary().vacant
                    || self.grouped(chat)
                    // Globe is about to prompt it.
                    || chat.on_board()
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
            if i != self.selected && !self.grouped(thread.read(cx)) {
                moved |= thread.update(cx, |chat, cx| chat.settle_if_idle(now, cx));
            }
        }
        moved
    }
}

impl Shell {
    pub(super) fn chat(
        &self,
        record: Record,
        project: &crate::spaces::Project,
        home: Home,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<Chat> {
        // This runs for every saved thread. Listen here only to the chat itself.
        // What an open chat needs goes in `Shown`.
        let engine = home
            .computer
            .as_ref()
            .map(|computer| computer.read(cx).engine.clone())
            .unwrap_or_else(|| self.engine.clone());
        let chat = cx.new(|cx| {
            let default = project.profile.model.clone();
            let local = home.computer.is_none();
            let mut chat = Chat::with_default(&engine, record, default, home);
            if local && project.instructions.is_some() {
                chat.set_instructions(project.instructions, cx);
            }
            chat
        });
        cx.subscribe(&chat, |shell, chat, _: &Focused, cx| {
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
        cx.subscribe_in(&chat, window, |shell, chat, _: &Changed, window, cx| {
            let chat_state = chat.read(cx).summary();
            if !chat_state.open() {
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
        })
        .detach();
        cx.subscribe(&chat, |shell, chat, _: &Closing, cx| {
            shell.offer_thread(&chat, cx);
        })
        .detach();
        cx.subscribe_in(&chat, window, |shell, chat, _: &Settled, window, cx| {
            shell.leave_settled(chat, window, cx);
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
        cx.subscribe_in(&chat, window, |shell, chat, BranchOff(turn), window, cx| {
            shell.branch_off(chat, *turn, window, cx);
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
        cx.subscribe_in(&chat, window, |shell, _, _: &ToggleThreads, window, cx| {
            shell.toggle_side(window, cx);
        })
        .detach();
        cx.subscribe(&chat, |shell, chat, _: &FoundRepository, cx| {
            let mut own = shell.spaces[..shell.own_spaces()].iter();
            if let Some(space) = own.find(|space| space.threads.contains(&chat)) {
                space.board.update(cx, |board, _| board.link());
            }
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
        let chat = self.chat(record, &from.project, from.home(), window, cx);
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
        let listing = match result {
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
        if self.unread.threads(root, &listing) && i == self.active {
            cx.notify();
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
        let used = records
            .iter()
            .map(|record| record.updated_ms)
            .max()
            .unwrap_or_default();
        self.show_threads(i, records, used, window, cx);
    }

    /// Lists threads that the space doesn't have yet. `used` is when one of them
    /// last was, in milliseconds since 1970.
    pub(super) fn show_threads(
        &mut self,
        i: usize,
        records: Vec<Record>,
        used: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let elsewhere = self.spaces[i].is_elsewhere();
        let width = self.sidebar_size(window).width;
        let shown = self.shown_spaces(width, cx);
        let project = &mut self.spaces[i].project;
        project.used_ms = project.used_ms.max(used);
        let switched = shown != self.shown_spaces(width, cx);
        let project = &self.spaces[i].project;
        let last = project.last_thread.as_deref();
        let grouped = |r: &Record| project.groups.members(&r.id).is_some();
        // The turns of a thread elsewhere aren't here yet, so it only looks bare.
        let shows = |r: &Record| elsewhere || !r.bare() || grouped(r);
        let newest = records
            .iter()
            .position(|r| shows(r) && !r.settled && Some(r.id.as_str()) == last)
            // The chats of the space's agents open only when the user asks.
            .or_else(|| {
                let own = |r: &Record| shows(r) && !r.settled && r.seat.is_none();
                records.iter().position(own)
            });
        let project = &self.spaces[i].project;
        let chats = records
            .into_iter()
            .map(|record| self.chat(record, project, self.spaces[i].home(), window, cx))
            .collect::<Vec<_>>();
        if !elsewhere {
            self.engine.loaded(&self.spaces[i].project.root);
        }
        // The switcher shows what is going on in every space, but a thread read
        // from disk has no agent. The rest of a space only shows while it is
        // visible, unless its age brings it into the switcher.
        let redraw = switched
            || i == self.active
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
        } else if elsewhere {
            // Started there meanwhile, so they are the newest.
            space.selected += chats.len();
            space.threads.splice(0..0, chats);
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
        let from = self.open_now();
        if from.entity_id() != id {
            self.last = Some(from);
        }
        let space = &mut self.spaces[self.active];
        let Some(index) = space.threads.iter().position(|t| t.entity_id() == id) else {
            return;
        };
        space.restore_latest = false;
        space.selected = index;
        space.drop_vacant(cx);
        // `show` redraws below.
        let _ = space.settle_idle(cx);
        space.reveal_selected(cx);
        let id = space.threads[space.selected].read(cx).id().to_owned();
        space.project.last_thread = Some(id);
        self.clear_lost(self.active, window, cx);
        self.save();
        self.watch_selected(cx);
        self.show(Page::Chat, window, cx);
    }

    pub(super) fn new_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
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
            space.home(),
            window,
            cx,
        );
        let id = chat.entity_id();
        self.spaces[self.active].threads.insert(0, chat);
        self.select_thread(id, window, cx);
    }

    /// Opens the thread below the one that was just settled, or an empty one
    /// when the list is clear.
    fn leave_settled(&mut self, chat: &Entity<Chat>, window: &mut Window, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
        if self.talk.is_some() || space.page != Page::Chat || space.threads[space.selected] != *chat
        {
            return;
        }
        let sections = space.sections(cx);
        let rows = &sections[Section::Threads as usize].1;
        let below = rows.iter().find(|row| row.first() > space.selected);
        match below.or(rows.last()) {
            Some(row) => {
                let next = space.threads[row.first()].entity_id();
                self.select_thread(next, window, cx);
            }
            None => self.new_thread(window, cx),
        }
    }

    pub(super) fn settle_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let shown = self.talk.is_none() && self.spaces[self.active].page == Page::Chat;
        if shown && !self.just_took(cx) {
            self.focused_chat(window, cx)
                .update(cx, |chat, cx| chat.toggle_settled(cx));
        }
    }

    /// Globe can stay open for weeks, so launching is not the only time to look.
    pub(super) fn settle_idle_threads(cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(IDLE_CHECK).await;
                if this.update(cx, Self::settle_every_idle).is_err() {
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
        let looking = window.is_window_active() && self.welcome.is_none();
        let shown = self.panel.is_none() && self.talk.is_none() && !self.covered;
        if looking && shown && space.page == Page::Chat {
            let mut panes = space.panes(cx);
            panes.retain(|i| !space.shows_one() || *i == space.selected);
            for i in panes {
                space.threads[i].update(cx, |chat, cx| chat.mark_read(cx));
            }
        }
    }

    pub(super) fn thread_list(&self, index: usize, cx: &mut Context<Self>) -> Div {
        let space = &self.spaces[index];
        let mut list = div().flex().flex_col().gap(ROW_GAP).pb(px(10.));
        let mut first = true;
        let twins = Rc::new(space.twins(cx));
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
                list = list.child(heading(section, first));
            }
            first = false;
            if rows.is_empty() {
                continue;
            }
            let rows = rows.into_iter().map(|row| (row.height(), row)).collect();
            list = list.child(self.thread_rows(index, rows, twins.clone(), cx));
        }
        list
    }

    /// Leaves room for every row, and builds the ones in view.
    fn thread_rows(
        &self,
        index: usize,
        rows: Vec<(Pixels, Row)>,
        twins: Rc<Twins>,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let shell = cx.entity();
        let total = rows.iter().fold(-ROW_GAP, |sum, row| sum + row.0 + ROW_GAP);
        let space = &self.spaces[index];
        let reveal = space.reveal.then_some(space.selected);
        let scroll = space.list_scroll.clone();
        canvas(
            move |bounds, window, cx| {
                let view = window.content_mask().bounds;
                let mut top = bounds.top();
                let mut drawn = Vec::new();
                for (height, row) in rows {
                    let origin = point(bounds.left(), top);
                    top += height + ROW_GAP;
                    if reveal.is_some_and(|i| row.holds(i)) {
                        shell.update(cx, |shell, _| shell.spaces[index].reveal = false);
                        bring_into_view(&scroll, origin.y, height, view, window);
                    }
                    if origin.y + height <= view.top() || origin.y >= view.bottom() {
                        continue;
                    }
                    let mut row = shell.update(cx, |shell, cx| match row {
                        Row::Thread(i) => {
                            let row = shell.thread_row(index, i, false, &twins, cx);
                            row.into_any_element()
                        }
                        Row::Group(items) => shell
                            .group_row(index, &items, &twins, cx)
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
