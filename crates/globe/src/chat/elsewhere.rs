//! What a chat does differently when its thread is on another computer.
use super::Chat;
use crate::ui::button;
use crate::press::{Fixed, Press};
use globe_engine::thread::{Action, Thread};
use gpui::{prelude::*, *};

impl Chat {
    /// Has the copy kept up to date while this chat is on screen.
    pub(crate) fn look(&mut self, on: bool) {
        if on && self.look.is_none() {
            self.look = Some(self.thread.look());
        } else if !on {
            self.look = None;
        }
    }

    /// The other computer no longer has the thread, or the space it is in.
    pub(crate) fn lose(&mut self, lost: bool, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.lost, lost) != lost {
            cx.notify();
        }
    }

    /// Nobody has sent a prompt here, so the other computer doesn't know it.
    pub(crate) fn is_only_here(&self) -> bool {
        self.unsent() && self.thread.read(Thread::current)
    }

    pub(crate) fn is_lost(&self) -> bool {
        self.lost
    }

    /// Whether there are words here that nobody has sent.
    pub(crate) fn has_text(&self, cx: &App) -> bool {
        let typed = self.draft_field().map(|draft| draft.read(cx).value());
        match typed {
            Some(typed) => !typed.trim().is_empty(),
            None => self
                .thread
                .read(|thread| !thread.record().draft.trim().is_empty()),
        }
    }

    /// Whether a prompt can go now. One that can't still says why when it is sent.
    pub(super) fn is_reached(&self, cx: &App) -> bool {
        let computer = self.computer.as_ref();
        computer.is_none_or(|computer| computer.read(cx).is_reached())
    }

    /// Whether the thread's computer can say what the agent changed there.
    pub(crate) fn shows_changes(&self) -> bool {
        self.computer.is_some() && self.thread.shows_changes()
    }

    /// Whether the thread's computer can do this for a window elsewhere.
    pub(crate) fn allows(&self, action: &Action) -> bool {
        self.thread.allows(action)
    }

    /// Puts a prompt that never went back into the composer, unless it is there.
    pub(super) fn take_back_far(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.draft(window, cx);
        let typed = draft.read(cx).value();
        let whole = |text: &str| format!("\n\n{}\n\n", text.trim());
        if whole(&typed).contains(&whole(text)) {
            return;
        }
        let both = match typed.trim() {
            "" => text.to_owned(),
            _ => format!("{typed}\n\n{text}"),
        };
        draft.update(cx, |draft, cx| {
            // Whoever is typing goes on where they are.
            let at = match typed.trim() {
                "" => both.len(),
                _ => draft.cursor(),
            };
            draft.set_value(both, window, cx);
            draft.set_selected_range(at..at, cx);
        });
        // Written as a prompt, so it must not answer an open request.
        self.reply_to = None;
        self.keep_draft(cx);
    }

    /// The names of the space and of its computer, if that is another one.
    pub(super) fn place(&self, cx: &App) -> Option<(String, SharedString)> {
        let computer = self.computer.as_ref()?.read(cx);
        let root = self.thread.read(|thread| thread.record().project.clone());
        let spaces = computer.engine.spaces();
        let space = spaces.into_iter().find(|space| space.root == root);
        Some((
            space.map_or_else(String::new, |space| space.name),
            computer.name.clone(),
        ))
    }

    /// The thread has turns over there, and none of them are here yet.
    pub(super) fn unread_yet(&self) -> bool {
        self.unsent() && !self.thread.read(Thread::current)
    }

    /// Takes the place of what a new thread says until the turns are here.
    pub(super) fn reading(&self, cx: &App) -> Option<Div> {
        let computer = self.computer.as_ref().filter(|_| self.unread_yet())?;
        // The line above the composer says why nothing comes.
        let waits = !self.lost && computer.read(cx).line().is_none();
        Some(
            div()
                .debug_selector(|| "reading".into())
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(13.))
                .text_color(rgb(0xaaa7b7))
                .children(waits.then_some("Reading this thread…")),
        )
    }

    /// Why this chat may be old, and why a prompt can't go now.
    pub(super) fn computer_line(&self, cx: &mut Context<Self>) -> Option<Div> {
        let computer = self.computer.as_ref()?;
        let known = computer.read(cx);
        let (text, retry) = match known.line() {
            Some(line) => (line.text, line.retry),
            None if self.lost => {
                let what = match self.is_only_here() {
                    true => "space",
                    false => "thread",
                };
                (format!("{} no longer has this {what}.", known.name), false)
            }
            None => return None,
        };
        let text = match known.gone || self.lost {
            true => format!("{text} Copy what you still need."),
            false => text,
        };
        let computer = computer.clone();
        Some(
            div()
                .debug_selector(|| "computer-line".into())
                .flex()
                .items_center()
                .gap(px(10.))
                .text_size(px(13.))
                .text_color(rgb(0xbab6ca))
                .child(div().min_w_0().flex_1().child(text))
                .when(retry, |line| {
                    line.child(
                        button("computer-retry", "Try again now")
                            .role(Role::Button)
                            .aria_label("Try again now")
                            .acts_on(Fixed)
                            .on_click(move |_, _, cx| {
                                computer.update(cx, |computer, cx| computer.try_again(cx));
                            }),
                    )
                }),
        )
    }
}
