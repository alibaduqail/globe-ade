//! What the keyboard reaches without the pointer: the next thread, the next
//! pane and the way back to the prompt.
use super::{NextThread, Page, PaneLeft, PaneRight, PreviousThread, Shell};
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn keyboard(root: Div, cx: &mut Context<Self>) -> Div {
        root.on_action(cx.listener(|this, _: &NextThread, w, cx| this.step_thread(true, w, cx)))
            .on_action(
                cx.listener(|this, _: &PreviousThread, w, cx| this.step_thread(false, w, cx)),
            )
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

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.is_some() || self.thread_menu.is_some() {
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
