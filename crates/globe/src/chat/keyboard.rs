//! What the shell asks of a chat for the Escape key and the command bar.
use super::{Chat, Page, Tool};
use crate::live::{Place, Way};
use globe_engine::thread::{Thread, Transcript};
use gpui::{App, Context, Focusable, KeyDownEvent, Keystroke, Window};

impl Chat {
    /// Returns from a tool to the prompt, and says whether it did. A tool
    /// beside the chat stays open. Escape in a terminal belongs to the program
    /// that runs there.
    ///
    /// Hiding a tool keeps its view, so what was typed in it is still there.
    pub(crate) fn escape_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if matches!(&self.picker, Some(super::Picker::Compare(review)) if review.picker_focus(cx).is_none())
        {
            self.close_picker(cx);
            self.focus_draft(window, cx);
            return true;
        }
        if matches!(self.page, Page::TurnMap(_)) {
            self.escape_turn_map(window, cx);
            return true;
        }
        if self.tools.active == Some(Tool::Launcher) {
            self.dismiss_launcher(window, cx);
            return true;
        }
        if self.tools.active == Some(Tool::Diff)
            && let Some(review) = &self.tools.review
            && (!self.beside() || !self.draft_focused(window, cx))
        {
            // It has questions and a filter that close first, and stays while Git writes.
            if !review.update(cx, |review, cx| review.escape(window, cx)) {
                self.back_to_chat(window, cx);
            }
            return true;
        }
        if self.reads() && self.finding(cx) {
            let live = self.live(window, cx);
            live.update(cx, |live, cx| live.close_find(window, cx));
            return true;
        }
        let tool = self.tools.active;
        if !self.can_open_tool(cx) || tool.is_none() || tool == Some(Tool::Terminal) {
            return false;
        }
        if self.beside() {
            self.focus_draft(window, cx);
        } else {
            self.hide_tool(window, cx);
        }
        true
    }

    /// A click on a reply gives it the keyboard, to copy from it. Whoever types then means
    /// the message.
    pub(crate) fn type_from_anywhere(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Keystroke {
            modifiers,
            key_char,
            ..
        } = &event.keystroke;
        let typed = key_char.as_deref().unwrap_or_default();
        // An accent that waited for its letter comes as two, and would be wrong like that.
        let mut signs = typed.chars();
        let sign = signs.next().filter(|_| signs.next().is_none());
        let is_text = sign.is_some_and(|c| !c.is_control() && c != ' ');
        if !is_text || modifiers.control || modifiers.platform || modifiers.function {
            return;
        }
        // Another page or a tool in its place covers the message.
        let covered = self.tools.active.is_some() && !self.beside();
        if covered || !matches!(self.page, Page::Chat) {
            return;
        }
        let Some(shown) = &self.shown else { return };
        let live = shown.live.read(cx);
        let reads = live.focused(window, cx) && !live.find_focused(window, cx);
        if reads || shown.focus.is_focused(window) {
            let draft = shown.draft.clone();
            draft.focus_handle(cx).focus(window, cx);
            draft.update(cx, |draft, cx| draft.insert(typed.to_owned(), window, cx));
            cx.stop_propagation();
        }
    }

    /// Whether the conversation is on screen, with something in it.
    fn reads(&self) -> bool {
        let covered = self.tools.active.is_some() && !self.beside();
        matches!(self.page, Page::Chat) && !covered && self.picker.is_none() && !self.unsent()
    }

    fn finding(&self, cx: &App) -> bool {
        let shown = self.shown.as_ref();
        shown.is_some_and(|shown| shown.live.read(cx).finding())
    }

    /// Moves through the conversation, or page by page through a request that is
    /// longer than its card, unless the keyboard is in a tool beside it. Returns
    /// whether it did.
    pub(crate) fn go(&mut self, way: Way, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.reads() {
            return false;
        }
        let live = self.live(window, cx);
        let here = self.draft(window, cx).focus_handle(cx).is_focused(window)
            || live.read(cx).find_focused(window, cx);
        if self.tools.active.is_some() && !here {
            return false;
        }
        if let Way::Page(on) = way
            && self.page_request(on, cx)
        {
            return true;
        }
        if matches!(way, Way::Match(_)) && !self.finding(cx) {
            return self.find(window, cx);
        }
        live.update(cx, |live, cx| live.go(way, cx));
        true
    }

    /// Opens the search of what has the keyboard, or that of the conversation.
    /// Returns whether there is one.
    pub(crate) fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Page::TurnMap(map) = &self.page {
            return map.find(window, cx);
        }
        if self.tools.active == Some(Tool::Diff)
            && let Some(review) = &self.tools.review
            && (!self.beside() || !self.draft_focused(window, cx))
        {
            review.update(cx, |review, cx| review.find(window, cx));
            return true;
        }
        let in_tool = self
            .tool_focus(cx)
            .is_some_and(|focus| focus.contains_focused(window, cx));
        if self.tools.active == Some(Tool::Files)
            && (in_tool || !self.beside())
            && matches!(self.page, Page::Chat)
            && let Some(files) = self.tools.files()
        {
            files.update(cx, |files, cx| files.find(window, cx));
            return true;
        }
        if !self.reads() {
            return false;
        }
        let live = self.live(window, cx);
        live.update(cx, |live, cx| live.open_find(window, cx));
        true
    }

    pub(crate) fn allows_thread_link(&self, target: &Self, turn: Option<usize>) -> bool {
        self.thread.allows_thread_link(&target.thread, turn)
    }

    pub(crate) fn show_turn(&mut self, turn: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.close_picker(cx);
        if self.reviewing(cx) {
            self.back_to_chat(window, cx);
        }
        self.show_conversation();
        self.live(window, cx)
            .update(cx, |live, cx| live.show_turn(turn, cx));
        cx.notify();
    }

    /// Shows the conversation at a place, with these words found in it.
    pub(crate) fn find_at(
        &mut self,
        place: Place,
        words: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_picker(cx);
        self.show_conversation();
        let live = self.live(window, cx);
        live.update(cx, |live, cx| live.find_at(place, words, window, cx));
        cx.notify();
    }

    /// What was said here, for a search. It opens nothing.
    pub(crate) fn transcript(&self) -> Transcript {
        self.thread.read(Thread::transcript)
    }

    pub(crate) fn tool_open(&self, cx: &App) -> bool {
        matches!(self.page, Page::TurnMap(_))
            || (self.tools.active.is_some() && self.can_open_tool(cx))
    }

    /// Leaves Changes, or else the tool that is open.
    pub(crate) fn leave_tool(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.page, Page::TurnMap(_)) {
            self.close_turn_map(window, cx);
        } else if self.reviewing(cx) {
            self.back_to_chat(window, cx);
        } else {
            self.hide_tool(window, cx);
        }
    }

    /// Whether there is only the conversation, without a tool, a picker or the changes.
    pub(crate) fn shows_only_chat(&self, cx: &App) -> bool {
        !self.tool_open(cx) && self.picker.is_none() && matches!(self.page, Page::Chat)
    }

    /// Whether the composer has the focus and nothing in it.
    pub(crate) fn composes_nothing(&self, window: &Window, cx: &App) -> bool {
        self.draft_field().is_some_and(|draft| {
            draft.focus_handle(cx).is_focused(window) && draft.read(cx).value().is_empty()
        })
    }

    /// Whether the name field can open.
    pub(crate) fn can_rename(&self) -> bool {
        self.thread.preparing().is_none()
            && matches!(self.page, Page::Chat)
            && self.rename.is_none()
    }

    /// Whether the keyboard is in the composer, or in a tool with its own use for Escape.
    pub(crate) fn keeps_the_keys(&self, window: &Window, cx: &App) -> bool {
        let composer = self.draft_field().map(|draft| draft.focus_handle(cx));
        let mut places = composer.into_iter().chain(self.tool_focus(cx));
        places.any(|place| place.contains_focused(window, cx))
    }

    /// The name field and the model picker are part of the conversation, which
    /// a tool that is not beside it covers.
    pub(super) fn show_conversation(&mut self) {
        if matches!(self.page, Page::TurnMap(_)) {
            self.page = Page::Chat;
            self.hold();
        }
        if !self.beside() {
            self.tools.active = None;
        }
    }

    #[cfg(test)]
    pub(crate) fn typed(&self, cx: &App) -> String {
        self.draft_value(cx).to_string()
    }

    #[cfg(test)]
    pub(crate) fn has_transcript(&self) -> bool {
        self.thread.read(|thread| thread.record().opened())
    }

    #[cfg(test)]
    pub(crate) fn find_state(&self, cx: &App) -> (Option<usize>, usize) {
        let shown = self.shown.as_ref().expect("a chat on screen");
        shown.live.read(cx).find_state()
    }
}
