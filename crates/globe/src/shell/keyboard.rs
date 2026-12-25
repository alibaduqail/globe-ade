//! What the keyboard reaches without the pointer: the next thread, the next
//! pane and the way back to the prompt.
use super::{
    NextThread, NextWaiting, Page, PaneLeft, PaneRight, PreviousThread, Shell, board::Spot,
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

    /// Opens the next thread that needs the user: first those below the open one,
    /// then those of the other spaces, and last those above it. Without one, it
    /// opens what the agents ask on their boards.
    pub(super) fn next_waiting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.spaces.len();
        let mut waiting = Vec::new();
        for index in (0..count).map(|step| (self.active + step) % count) {
            let space = &self.spaces[index];
            let threads = space.waiting(cx).into_iter();
            waiting.extend(threads.map(|i| space.threads[i].clone()));
        }
        let space = &self.spaces[self.active];
        let open = &space.threads[space.selected];
        if self.talk.is_none()
            && space.page == Page::Chat
            && let Some(at) = waiting.iter().position(|thread| thread == open)
        {
            waiting.rotate_left(at + 1);
        }
        if let Some(next) = waiting.first() {
            self.open_thread(next, window, cx);
        } else if self.needing(cx) > 0 {
            // A question or a mention on a board.
            self.open_needs(window, cx);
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
        self.commands = None;
        if self.panel.is_some() {
            self.close_settings(window, cx);
        }
        self.switch(index, window, cx);
        self.spaces[index].reveal = true;
        self.select_thread(thread.entity_id(), window, cx);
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
                return;
            }
        }
        cx.stop_propagation();
    }
}
