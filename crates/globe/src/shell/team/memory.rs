//! The project memory as text to read and edit. Agents write in it too, so what
//! the user types never replaces text that they have not seen.
use super::{AMBER, NOTE};
use crate::{
    press::{Fixed, Press},
    shell::{board::Board, settings::button},
};
use globe_core::readable::visible;
use gpui::{prelude::*, *};
use gpui_component::input::{InputEvent, Textarea, TextareaState};

/// The host refuses more than this.
pub(super) const LIMIT: usize = 16 << 10;

pub(super) struct Memory {
    board: Entity<Board>,
    pub(super) text: Entity<TextareaState>,
    /// The memory that the user started from.
    base: String,
}

impl Memory {
    pub fn new(board: Entity<Board>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let base = board.read(cx).memory().to_owned();
        let text = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(5, 14)
                .placeholder("Nothing yet. For example: run the tests before you call work done.")
                .default_value(base.clone())
        });
        cx.subscribe(&text, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        })
        .detach();
        cx.observe_in(&board, window, |this, board, window, cx| {
            let now = board.read(cx).memory().to_owned();
            let typed = this.text.read(cx).value();
            if typed == this.base || typed == now {
                this.take(now, window, cx);
            }
            cx.notify();
        })
        .detach();
        Self { board, text, base }
    }

    /// Shows the memory of the host in place of what the user typed.
    fn take(&mut self, now: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.text.read(cx).value() != now {
            let text = now.clone();
            self.text
                .update(cx, |field, cx| field.set_value(text, window, cx));
        }
        self.base = now;
        cx.notify();
    }

    pub fn changed(&self, cx: &App) -> bool {
        self.text.read(cx).value() != self.base
    }

    pub fn saving(&self, cx: &App) -> bool {
        self.board.read(cx).saving_memory()
    }

    /// Somebody else changed it while the user was editing.
    fn conflict(&self, cx: &App) -> bool {
        self.board.read(cx).memory() != self.base
    }

    /// Sends the text to the host, unless something is in the way that the page
    /// shows. Returns whether it was sent.
    pub fn save(&mut self, cx: &mut Context<Self>) -> bool {
        let text = self.text.read(cx).value().to_string();
        if self.conflict(cx) || text.len() > LIMIT || self.saving(cx) {
            return false;
        }
        let base = self.base.clone();
        self.board
            .update(cx, |board, cx| board.save_memory(text, base, cx));
        self.saving(cx)
    }

    fn choice(&self, cx: &mut Context<Self>) -> Div {
        let now = visible(self.board.read(cx).memory()).into_owned();
        div()
            .debug_selector(|| "memory-changed".into())
            .p(px(11.))
            .rounded(px(10.))
            .bg(rgb(AMBER).opacity(0.09))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(rgb(AMBER))
                    .child("The memory changed while you were editing. It now says:"),
            )
            .child(
                div()
                    .id("memory-now")
                    .max_h(px(110.))
                    .overflow_y_scroll()
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .child(if now.trim().is_empty() {
                        "(nothing)".into()
                    } else {
                        now
                    }),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        button("memory-theirs", "Use the new one")
                            .debug_selector(|| "memory-theirs".into())
                            .role(Role::Button)
                            .tab_index(0)
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let now = this.board.read(cx).memory().to_owned();
                                this.take(now, window, cx);
                            })),
                    )
                    .child(
                        button("memory-mine", "Keep mine")
                            .debug_selector(|| "memory-mine".into())
                            .role(Role::Button)
                            .tab_index(0)
                            .acts_on(Fixed)
                            .on_click(cx.listener(|this, _, _, cx| {
                                // Save replaces what the user has just been shown.
                                this.base = this.board.read(cx).memory().to_owned();
                                cx.notify();
                            })),
                    ),
            )
    }
}

impl Render for Memory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let board = self.board.read(cx);
        let note = |id: &'static str, words: String| {
            div()
                .debug_selector(move || id.into())
                .text_size(px(12.))
                .line_height(px(18.))
                .text_color(rgb(NOTE))
                .child(words)
        };
        if board.memory_unreadable() {
            let why = "Globe can’t read the project memory, so it leaves the file alone.";
            return div().child(note("memory-unreadable", why.into()).text_color(rgb(AMBER)));
        }
        if board.state().is_none() {
            return div().child(note("memory-loading", "Reading the project memory…".into()));
        }
        let refused = board.refused().filter(|refused| refused.sent.is_none());
        let refused = refused.map(|refused| refused.why.clone());
        let size = self.text.read(cx).value().len();
        let words = format!(
            "{:.1} of {} KB",
            // A short note is not nothing.
            (size as f32 / 102.4).ceil() / 10.,
            LIMIT >> 10
        );
        let words = match (self.saving(cx), size > LIMIT) {
            (true, _) => "Saving…".into(),
            (_, true) => format!("{words}. Shorten it before you save."),
            _ => words,
        };
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .debug_selector(|| "memory-text".into())
                    .child(Textarea::new(&self.text).aria_label("Project memory")),
            )
            .child(
                note("memory-size", words).when(size > LIMIT, |note| note.text_color(rgb(AMBER))),
            )
            .children(refused.map(|why| note("memory-refused", why).text_color(rgb(0xffafa8))))
            .when(self.conflict(cx) && !self.saving(cx), |s| {
                s.child(self.choice(cx))
            })
    }
}
