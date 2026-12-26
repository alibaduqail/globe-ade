//! Hears the keys that answer a request and stop a reply, and passes them to the
//! focused pane while nothing is in front of it.

use super::{AllowRequest, DenyRequest, Page, Shell, StopReply, shortcuts};
use crate::chat::Chat;
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn answer_keys(root: Div, cx: &mut Context<Self>) -> Div {
        // The keys that answer are heard as keys, not as their actions, because
        // only a key says whether it is being held.
        root.capture_key_down(cx.listener(Self::answer_key_down))
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if this.answer_down.as_ref() == Some(&event.keystroke.key) {
                    this.answer_down = None;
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

    pub(super) fn chat_in_front(&self, window: &Window, cx: &App) -> Option<Entity<Chat>> {
        let covered = self.finder.is_some()
            || self.thread_menu.is_some()
            || self.talk.is_some()
            || self.covered
            || self.spaces[self.active].page != Page::Chat;
        (!covered).then(|| self.focused_chat(window, cx))
    }

    fn answer_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let allows = shortcuts::is(key, &AllowRequest, cx);
        if !allows && !shortcuts::is(key, &DenyRequest, cx) {
            return;
        }
        // X11 sends a held key as new presses, and does report its release.
        // macOS marks a repeat, and may report no release while Command is down.
        let unmarked = cx.platform_info().os == OperatingSystem::Linux
            && self.answer_down.as_ref() == Some(&key.key);
        self.answer_down = Some(key.key.clone());
        let held = event.is_held || unmarked;
        if let Some(chat) = self.chat_in_front(window, cx)
            && chat.update(cx, |chat, cx| match allows {
                true => chat.allow_key(held, window, cx),
                false => chat.deny_key(held, window, cx),
            })
        {
            cx.stop_propagation();
        }
    }
}
