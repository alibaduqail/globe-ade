//! What the keyboard reaches without the pointer: the next thread, the next
//! pane and the way back to the prompt.
use super::{
    CloseWindow, LastThread, NextThread, NextWaiting, Page, PaneLeft, PaneRight, PreviousThread,
    Shell, Space, shortcuts::ProjectSlot,
};
use crate::chat::Chat;
use globe_engine::thread::IdlePrompt;
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn keyboard(root: Div, cx: &mut Context<Self>) -> Div {
        root.on_action(cx.listener(|this, _: &NextThread, w, cx| this.step_thread(true, w, cx)))
            .on_action(
                cx.listener(|this, _: &PreviousThread, w, cx| this.step_thread(false, w, cx)),
            )
            .on_action(cx.listener(|this, _: &NextWaiting, w, cx| this.next_waiting(w, cx)))
            .on_action(cx.listener(|this, _: &LastThread, w, cx| this.last_thread(w, cx)))
            .on_action(
                cx.listener(|this, slot: &super::navigation::ThreadSlot, w, cx| {
                    if let Some(chat) = this.listed_threads(cx).get(slot.0) {
                        this.open_thread(chat, w, cx);
                    }
                }),
            )
            .on_action(cx.listener(Self::review_script_shortcut))
            .on_action(cx.listener(|this, slot: &ProjectSlot, w, cx| {
                let index = this.project_indices().nth(slot.0);
                if let Some(index) = index {
                    this.switch(index, w, cx);
                }
            }))
            .on_action(|_: &CloseWindow, w, _| super::leave::close(w))
            .on_action(cx.listener(|this, _: &PaneRight, w, cx| this.step_pane(true, w, cx)))
            .on_action(cx.listener(|this, _: &PaneLeft, w, cx| this.step_pane(false, w, cx)))
            // Whatever is smaller than a tool takes Escape first and keeps it.
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                    this.escape(w, cx);
                }
            }))
    }

    pub(super) fn listed_threads(&self, cx: &App) -> Vec<Entity<Chat>> {
        let space = &self.spaces[self.active];
        if self.in_inbox() {
            self.attention_threads(cx)
        } else if self.all_projects() {
            self.inbox_threads(cx)
        } else {
            space
                .listed(cx)
                .into_iter()
                .map(|i| space.threads[i].clone())
                .collect()
        }
    }

    pub(super) fn send_background(
        &mut self,
        chat: &Entity<Chat>,
        expected: Option<&IdlePrompt>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.stash.is_some()
            || self.server_view().is_some()
            || self.panel.is_some()
            || self.question.is_some()
            || self.overlaid()
            || self.chat_in_front(window, cx).as_ref() != Some(chat)
        {
            return;
        }
        let Some(prompt) = chat.read(cx).background_prompt(window, cx) else {
            return;
        };
        if expected.is_some_and(|shown| shown != &prompt) {
            return;
        }
        // Sending can move the source to Working and reorder the inbox.
        let next = if prompt.starts_thread() {
            None
        } else {
            self.listed_threads(cx)
                .into_iter()
                .skip_while(|thread| thread != chat)
                .nth(1)
        };
        let space = &self.spaces[self.active];
        let scratch = space.origin != super::Origin::Project;
        if next.is_none() && scratch && self.making_scratch {
            return;
        }
        let base = chat.read(cx).checkout_branch();
        if !chat.update(cx, |chat, cx| chat.send_background(&prompt, window, cx)) {
            return;
        }
        if let Some(next) = next {
            return self.open_thread(&next, window, cx);
        }
        let draft = prompt.next_draft(space.project.root.clone(), base);
        if scratch {
            return self.new_scratch_with(Some(draft), window, cx);
        }
        let fresh = self.list_first(self.active, draft, window, cx);
        self.select_thread(fresh.entity_id(), window, cx);
    }

    /// Goes around at the ends. From a thread the list leaves out, such as an
    /// empty new one, next is the first row and previous the last.
    fn step_thread(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let listed = self.listed_threads(cx);
        let Some(last) = listed.len().checked_sub(1) else {
            return;
        };
        let space = &self.spaces[self.active];
        let current = &space.threads[space.selected];
        let next = match listed.iter().position(|thread| thread == current) {
            Some(at) if forward => (at + 1) % listed.len(),
            Some(at) => at.checked_sub(1).unwrap_or(last),
            None if forward => 0,
            None => last,
        };
        self.open_thread(&listed[next], window, cx);
    }

    /// Opens the next thread that needs the user. Once none is left, it goes on with news
    /// from any space, what failed first, and then with work that no project has yet.
    pub(super) fn next_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(next) = self.waiting_thread(cx) {
            self.open_thread(&next, window, cx);
        }
    }

    pub(super) fn waiting_thread(&self, cx: &App) -> Option<Entity<Chat>> {
        if self.in_inbox() {
            return self.next_inbox_waiting(cx);
        }
        let waiting = if self.all_projects() {
            let questions = self
                .inbox_threads(cx)
                .into_iter()
                .filter(|thread| thread.read(cx).with_summary(|chat| chat.needs_attention))
                .collect();
            self.after_open(questions)
        } else {
            self.next_of(Space::waiting, cx)
        };
        waiting
            .or_else(|| self.next_news(cx))
            .or_else(|| self.next_to_review(cx))
    }

    /// The next thread with work that its project lacks. The open one comes last.
    pub(super) fn next_to_review(&self, cx: &App) -> Option<Entity<Chat>> {
        self.next_of(Space::to_review, cx)
    }

    /// The first of these threads below the open one, then of the other spaces, and last
    /// above it.
    fn next_of(&self, of: fn(&Space, &App) -> Vec<usize>, cx: &App) -> Option<Entity<Chat>> {
        let count = self.spaces.len();
        let mut threads = Vec::new();
        for index in (0..count).map(|step| (self.active + step) % count) {
            let space = &self.spaces[index];
            threads.extend(of(space, cx).into_iter().map(|i| space.threads[i].clone()));
        }
        self.after_open(threads)
    }

    pub(super) fn after_open(&self, mut threads: Vec<Entity<Chat>>) -> Option<Entity<Chat>> {
        let space = &self.spaces[self.active];
        let open = &space.threads[space.selected];
        if space.page == Page::Chat
            && let Some(at) = threads.iter().position(|thread| thread == open)
        {
            threads.rotate_left(at + 1);
        }
        threads.first().cloned()
    }

    fn next_news(&self, cx: &App) -> Option<Entity<Chat>> {
        let count = self.spaces.len();
        let spaces = (0..count).map(|step| (self.active + step) % count);
        let news = spaces.flat_map(|index| {
            let space = &self.spaces[index];
            let news = space.news(cx).into_iter();
            news.map(|(mark, i)| (mark, space.threads[i].clone()))
        });
        // The first of equals, so this space comes before the others.
        news.min_by_key(|(mark, _)| *mark).map(|(_, thread)| thread)
    }

    /// Goes back to the thread that was open before this one, and from there back
    /// here again.
    fn last_thread(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let last = self.last.as_ref().and_then(WeakEntity::upgrade);
        if let Some(last) = last {
            self.open_thread(&last, window, cx);
        }
    }

    /// Goes to a thread of any space, wherever the user is.
    pub(super) fn open_thread(
        &mut self,
        thread: &Entity<Chat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reveal_popout(thread, cx) {
            return;
        }
        let mut spaces = self.spaces.iter();
        let Some(index) = spaces.position(|space| space.threads.contains(thread)) else {
            return;
        };
        if self.welcome.is_some() {
            return;
        }
        self.leave_overlays(cx);
        // A notification or the last-thread shortcut can outlive an archive.
        if thread.read(cx).summary().visibility == crate::history::Visibility::Archived {
            self.open_panel(super::Panel::Archive, window, cx);
            return;
        }
        let from = self.open_now();
        // Open only the requested chat. Focusing the previous selection of
        // the destination project first would load it and mark it as read.
        let _ = self.change_project(index, cx);
        self.slide = None;
        self.spaces[index].reveal = true;
        self.select_thread(thread.entity_id(), window, cx);
        if self.panel.is_some() {
            self.close_settings(window, cx);
        }
        if from.entity_id() != thread.entity_id() {
            self.last = Some(from);
        }
    }

    pub(super) fn open_now(&self) -> WeakEntity<Chat> {
        let space = &self.spaces[self.active];
        space.threads[space.selected].downgrade()
    }

    fn step_pane(&mut self, right: bool, window: &mut Window, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
        if space.page != Page::Chat {
            return;
        }
        let panes = space.panes(cx);
        let at = panes.iter().position(|&i| i == space.selected);
        let next = at.and_then(|at| at.checked_add_signed(if right { 1 } else { -1 }));
        if let Some(&next) = next.and_then(|next| panes.get(next)) {
            self.go_to(next, window, cx);
        }
    }

    fn go_to(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let space = &mut self.spaces[self.active];
        space.reveal = true;
        let id = space.threads[index].entity_id();
        self.select_thread(id, window, cx);
    }

    /// Leads back to the composer from a button. A tool beside the chat, such as a
    /// terminal, must not get words that are meant for the agent.
    pub(super) fn focus_message(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let covered = self.profile.is_some() || self.overlaid() || self.finder.is_some();
        let space = &self.spaces[self.active];
        if covered || self.panel.is_some() || self.importing.is_some() || space.page != Page::Chat {
            return self.focus_page(window, cx);
        }
        let chat = space.threads[space.selected].clone();
        chat.update(cx, |chat, cx| chat.focus_draft(window, cx));
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.is_some() || self.thread_menu.is_some() {
            return;
        }
        if let Page::Board(spot) = self.spaces[self.active].page {
            let main = super::board::Spot::At(super::board::Place::Main);
            if spot == main {
                self.show(Page::Chat, window, cx);
            } else {
                self.show_talk(main, window, cx);
            }
        } else if self.spaces[self.active].page == Page::Graph {
            self.show(Page::Chat, window, cx);
        } else {
            let chat = self.focused_chat(window, cx);
            if !chat.update(cx, |chat, cx| chat.escape_tool(window, cx)) {
                if self.panel.is_some() || chat.read(cx).keeps_the_keys(window, cx) {
                    return;
                }
                // Nothing is left to close, and what is typed next is for the agent.
                self.focus_message(window, cx);
            }
        }
        cx.stop_propagation();
    }
}
