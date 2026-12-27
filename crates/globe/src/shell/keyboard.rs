//! What the keyboard reaches without the pointer: the next thread, the next
//! pane and the way back to the prompt.
use super::{
    CloseWindow, LastThread, NextThread, NextWaiting, Page, PaneLeft, PaneRight, PreviousThread,
    Shell, Space, board::Spot,
};
use crate::chat::Chat;
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn keyboard(root: Div, cx: &mut Context<Self>) -> Div {
        root.on_action(cx.listener(|this, _: &NextThread, w, cx| this.step_thread(true, w, cx)))
            .on_action(
                cx.listener(|this, _: &PreviousThread, w, cx| this.step_thread(false, w, cx)),
            )
            .on_action(cx.listener(|this, _: &NextWaiting, w, cx| this.next_waiting(w, cx)))
            .on_action(cx.listener(|this, _: &LastThread, w, cx| this.last_thread(w, cx)))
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

    /// Goes around at the ends. From a thread the list leaves out, such as an
    /// empty new one, next is the first row and previous the last.
    fn step_thread(&mut self, forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let space = &self.spaces[self.active];
        let listed = space.listed(cx);
        let Some(last) = listed.len().checked_sub(1) else {
            return;
        };
        let next = match listed.iter().position(|&i| i == space.selected) {
            Some(at) if forward => (at + 1) % listed.len(),
            Some(at) => at.checked_sub(1).unwrap_or(last),
            None if forward => 0,
            None => last,
        };
        self.go_to(listed[next], window, cx);
    }

    /// Opens the next thread that needs the user, or else what the agents ask on their
    /// boards. Once nothing is left, it goes on with news from any space, what failed
    /// first, and then with work that no project has yet.
    pub(super) fn next_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting = self.next_of(Space::waiting, cx);
        if waiting.is_none() && self.needing(cx) > 0 {
            // A question or a mention on a board.
            return self.open_needs(window, cx);
        }
        let next = waiting.or_else(|| self.next_news(cx));
        if let Some(next) = next.or_else(|| self.next_to_review(cx)) {
            self.open_thread(&next, window, cx);
        }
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
        let space = &self.spaces[self.active];
        let open = &space.threads[space.selected];
        if self.talk.is_none()
            && space.page == Page::Chat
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

    /// Opens the list of what waits for the user, wherever they are.
    pub(super) fn open_needs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.welcome.is_some() {
            return;
        }
        self.commands = None;
        if self.panel.is_some() {
            self.close_settings(window, cx);
        }
        self.show_talk(Spot::Needs, window, cx);
    }

    /// Goes to a thread of any space, wherever the user is.
    pub(super) fn open_thread(
        &mut self,
        thread: &Entity<Chat>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut spaces = self.spaces.iter();
        let Some(index) = spaces.position(|space| space.threads.contains(thread)) else {
            return;
        };
        if self.welcome.is_some() {
            return;
        }
        self.leave_overlays(cx);
        if self.panel.is_some() {
            self.close_settings(window, cx);
        }
        let from = self.open_now();
        self.switch(index, window, cx);
        self.spaces[index].reveal = true;
        self.select_thread(thread.entity_id(), window, cx);
        // On the way, the other space may have shown the thread it had open.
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
        if self.talk.is_some() || space.page != Page::Chat {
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
        let board = self.talk.is_some() || self.covered;
        if board || self.finder.is_some() || self.thread_menu.is_some() {
            return;
        }
        if self.spaces[self.active].page == Page::Graph {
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
