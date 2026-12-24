//! Hears the keys that allow a request and stop a reply, and passes them to the
//! focused pane while nothing is in front of it.

use super::{AllowRequest, Page, Shell, StopReply, shortcuts};
use crate::chat::Chat;
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn answer_keys(root: Div, cx: &mut Context<Self>) -> Div {
        // The allow key is heard as a key, not as its action, because only
        // the key says whether it is being held.
        root.capture_key_down(cx.listener(Self::allow_key_down))
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if event.keystroke.key == "enter" {
                    this.allow_down = false;
                }
            }))
            .on_action(cx.listener(|this, _: &StopReply, w, cx| {
                let stopped = this
                    .chat_in_front(w, cx)
                    .is_some_and(|chat| chat.update(cx, |chat, cx| chat.stop_key(w, cx)));
                if !stopped {
                    cx.propagate();
                }
            }))
    }

    fn chat_in_front(&self, window: &Window, cx: &App) -> Option<Entity<Chat>> {
        let covered = self.finder.is_some()
            || self.thread_menu.is_some()
            || self.spaces[self.active].page != Page::Chat;
        (!covered).then(|| self.focused_chat(window, cx))
    }

    fn allow_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !shortcuts::is(&event.keystroke, &AllowRequest, cx) {
            return;
        }
        // X11 sends a held key as new presses, and does report its release.
        // macOS marks a repeat, and may report no release while Command is down.
        let unmarked = cx.platform_info().os == OperatingSystem::Linux && self.allow_down;
        self.allow_down = true;
        let held = event.is_held || unmarked;
        if let Some(chat) = self.chat_in_front(window, cx)
            && chat.update(cx, |chat, cx| chat.allow_key(held, window, cx))
        {
            cx.stop_propagation();
        }
    }
}
