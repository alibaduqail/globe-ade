//! Hears the keys that answer a request and stop a reply, and passes them to the
//! focused pane while nothing is in front of it.

use super::shortcuts::composer::FollowUp;
use super::{AllowRequest, DenyRequest, Page, SendBackground, Shell, StopReply, shortcuts};
use crate::chat::Chat;
use gpui::{prelude::*, *};

impl Shell {
    pub(super) fn chat_in_front(&self, window: &Window, cx: &App) -> Option<Entity<Chat>> {
        let covered = self.finder.is_some()
            || self.thread_menu.is_some()
            || self.spaces[self.active].page != Page::Chat;
        (!covered)
            .then(|| self.focused_chat(window, cx))
            .filter(|chat| !self.popped(chat))
    }
}

impl ChatWindow for Shell {
    fn key_target(&self, w: &Window, cx: &App) -> Option<Entity<Chat>> {
        self.chat_in_front(w, cx)
    }

    fn held_key(&mut self) -> &mut Option<String> {
        &mut self.answer_down
    }

    fn submit_idle(&mut self, chat: &Entity<Chat>, w: &mut Window, cx: &mut Context<Self>) {
        self.send_background(chat, None, w, cx);
    }
}

pub(super) trait ChatWindow: Sized + 'static {
    fn key_target(&self, w: &Window, cx: &App) -> Option<Entity<Chat>>;
    fn held_key(&mut self) -> &mut Option<String>;
    fn submit_idle(&mut self, chat: &Entity<Chat>, w: &mut Window, cx: &mut Context<Self>);

    fn answer_keys(root: Div, cx: &mut Context<Self>) -> Div {
        // The keys that answer are heard as keys, not as their actions, because
        // only a key says whether it is being held.
        root.capture_key_down(cx.listener(Self::answer_key_down))
            .capture_key_up(cx.listener(|this, event: &KeyUpEvent, _, _| {
                if this.held_key().as_ref() == Some(&event.keystroke.key) {
                    *this.held_key() = None;
                }
            }))
            .on_action(cx.listener(|this, _: &StopReply, w, cx| {
                let stopped = this
                    .key_target(w, cx)
                    .is_some_and(|chat| chat.update(cx, |chat, cx| chat.stop_key(w, cx)));
                if !stopped {
                    cx.propagate();
                }
            }))
    }

    fn answer_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key = &event.keystroke;
        let allows = shortcuts::is(key, &AllowRequest, cx);
        let background = shortcuts::is(key, &SendBackground, cx);
        let denies = shortcuts::is(key, &DenyRequest, cx);
        let alternate = FollowUp::Alternate.matches(key, window, cx);
        let steer = FollowUp::SteerQueued.matches(key, window, cx);
        if !allows && !background && !denies && !alternate && !steer {
            return;
        }
        let Some(chat) = self.key_target(window, cx) else {
            return;
        };
        if background && !chat.read(cx).draft_focused(window, cx) {
            return;
        }
        // X11 sends a held key as new presses, and does report its release.
        // macOS marks a repeat, and may report no release while Command is down.
        let unmarked = cx.platform_info().os == OperatingSystem::Linux
            && self.held_key().as_ref() == Some(&key.key);
        *self.held_key() = Some(key.key.clone());
        let held = event.is_held || unmarked;
        if background {
            if !held {
                self.submit_idle(&chat, window, cx);
            }
            cx.stop_propagation();
        } else if chat.update(cx, |chat, cx| {
            if (allows && chat.allow_key(held, window, cx))
                || (denies && chat.deny_key(held, window, cx))
            {
                return true;
            }
            // On Linux Ctrl-Enter is also the alternate send key. It only
            // steers the queue when it cannot take text from this composer.
            let shared = cx.platform_info().os == OperatingSystem::Linux
                && key.key == "enter"
                && !key.modifiers.shift
                && !key.modifiers.alt;
            if steer && (!shared || !chat.draft_focused(window, cx) || chat.empty_for_steer(cx)) {
                return chat.steer_queued(held, window, cx);
            }
            alternate && chat.send_alternate(held, window, cx)
        }) {
            cx.stop_propagation();
        }
    }
}
