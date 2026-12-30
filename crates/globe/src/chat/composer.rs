//! The row under the draft: the model and effort on the left, and one round button on the right.
use super::{Chat, Picker, requests::Verdict};
use crate::{
    glyph,
    models::Catalog,
    motion::reduce_motion,
    press::{Fixed, Press, Serial},
    ui::{self, ACCENT, ON_ACCENT, Tip},
};
use globe_core::session::{Status, Turn, TurnState};
use globe_engine::thread::{Action, Done, IdlePrompt, Thread};
use gpui::{prelude::*, *};
use std::{sync::Arc, time::Duration};

const ARROW: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 16 16"><path d="M8 13V3M3.8 7.2L8 3l4.2 4.2" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##;
/// A dot on the edge of an otherwise empty square, so that turning the square moves it in a circle.
const MOON: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="46" height="46" viewBox="0 0 46 46"><circle cx="36.8" cy="9.2" r="3" fill="black"/></svg>"##;
const ORBIT: Duration = Duration::from_millis(2600);

/// `name` is what the button does, for its tooltip and for screen readers.
fn round(id: &'static str, name: &'static str, size: Rems) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(Role::Button)
        .aria_label(name)
        .tooltip(Tip::view(name))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .size(size)
        .flex_shrink_0()
        .relative()
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
}

impl Chat {
    pub(crate) fn delegated_from(&self, parent: &str) -> bool {
        self.thread
            .read(|thread| thread.record().delegated_by() == Some(parent))
    }

    fn can_delegate(&self) -> bool {
        use globe_core::runtime::{InteractionMode, Permissions};
        self.reply_to.is_none()
            && self.run_models.is_empty()
            && matches!(self.page, super::Page::Chat)
            && self.asked.is_none()
            && self.outgoing.is_none()
            && self.rewriting.is_none()
            && !self.pictures.adding()
            && self.pictures.list.is_empty()
            && self.thread.read(|t| {
                t.open()
                    && !t.record().unsent()
                    && t.record().delegation().is_none()
                    && t.record().board_agent().is_none()
                    && t.record().permissions != Permissions::Plan
                    && t.record().interaction != InteractionMode::Plan
            })
    }

    pub(crate) fn delegation_text(&self, cx: &App) -> Option<String> {
        if !self.can_delegate() {
            return None;
        }
        let draft = self.stash_draft(cx).ok()?;
        (!draft.text.trim().is_empty() && draft.pictures.is_empty()).then_some(draft.text)
    }

    pub(crate) fn background_prompt(&self, window: &Window, cx: &App) -> Option<IdlePrompt> {
        if !self.draft_focused(window, cx)
            || !matches!(self.page, super::Page::Chat)
            || self.picker.is_some()
            || self.rename.is_some()
            || self.mentions.visible
            || self.bringing()
            || self.branching
            || self.asked.is_some()
            || self.drafted_during_turn
            || self.outgoing.is_some()
            || self.rewriting.is_some()
            || self.pictures.adding()
            || !self.run_models.is_empty()
        {
            return None;
        }
        let draft = self.draft_message(cx);
        if draft.text.trim_start().starts_with(['/', '／']) {
            return None;
        }
        self.thread
            .read(|thread| thread.idle_prompt(cx.global::<Catalog>()))
            .filter(|prompt| prompt.message() == &draft)
    }

    pub(crate) fn send_background(
        &mut self,
        prompt: &IdlePrompt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.hold() {
            return false;
        }
        let sent = self.send_draft(window, cx, |_| Action::SubmitIdle(Box::new(prompt.clone())));
        cx.notify();
        sent == Ok(Done::Yes)
    }

    pub(super) fn board_row(&self, cx: &mut Context<Self>) -> Div {
        div()
            .debug_selector(|| "board-thread".into())
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(10.))
            .text_size(ui::pt(13.))
            .text_color(ui::MUTED)
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child("Send messages and manage this agent on the board."),
            )
            .child(
                ui::button("return-to-board", "Message board")
                    .acts_on(Fixed)
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::shell::OpenBoard), cx);
                    }),
            )
            .when(self.thread.busy(), |row| {
                row.child(self.stop_button(true, cx))
            })
    }

    pub(super) fn composer_row(&self, cx: &mut Context<Self>) -> Div {
        if let Some(Picker::Compare(review)) = &self.picker {
            return self.comparison_view(review, cx);
        }
        let busy = self.thread.busy();
        let typed = !self.draft_message(cx).is_blank();
        let (id, name) = if !self.run_models.is_empty() {
            ("send", "Send to selected models")
        } else if self.goal_draft(cx) {
            ("goal", "Send goal command")
        } else if self.replying_to(cx).is_some() {
            ("reply", self.decline_name())
        } else if typed && self.thread.can_queue() {
            ("queue", "Queue")
        } else {
            ("send", "Send")
        };
        let beside = id != "send";
        let row = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(px(6.))
            .child(
                self.selector(cx)
                    .flex_1()
                    .w(px(0.))
                    .h(ui::pt(30.))
                    .ml(px(-5.)),
            )
            .child(
                ui::button(
                    "add-pictures",
                    "Add pictures or files. Shift-click to paste copied file paths into your message.",
                )
                    .icon(glyph::PICTURE)
                    .quiet()
                    .acts_on(Fixed)
                    .on_click(cx.listener(|this, _, w, cx| {
                        if w.modifiers().shift {
                            this.paste_file_paths(w, cx);
                        } else {
                            this.choose_pictures(w, cx);
                        }
                    })),
            )
            .when(
                self.thread.read(|t| t.offers_plan(cx.global::<Catalog>())),
                |row| row.child(self.plan_button(cx)),
            );
        #[cfg(target_os = "macos")]
        let row = row.children(crate::shell::voice::microphone(self.draft_field(), cx));
        #[cfg(target_os = "macos")]
        let row = row.children(crate::shell::snapshots::snapshot_button(
            self.draft_field(),
            cx,
        ));
        let row = row.when(typed && self.can_delegate(), |row| {
            row.child(
                ui::button("delegate-draft", "Delegate draft")
                    .quiet()
                    .icon(glyph::BRANCH)
                    .tip("Delegate this draft to a new agent")
                    .acts_on(Fixed)
                    .on_click(|_, window, cx| {
                        window.dispatch_action(Box::new(crate::shell::DelegateDraft), cx)
                    }),
            )
        });
        row.when(busy, |row| row.child(self.stop_button(beside, cx)))
            .when(!busy || beside, |row| {
                row.child(self.send_button(id, name, typed, cx))
            })
    }

    fn send_button(
        &self,
        id: &'static str,
        name: &'static str,
        typed: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        round(id, name, ui::pt(32.))
            .bg(ACCENT)
            .when(!typed, |button| button.opacity(0.35))
            .when(typed, |button| {
                button.cursor_pointer().hover(|button| button.opacity(0.85))
            })
            .child(svg().data(ARROW).size(ui::pt(15.)).text_color(ON_ACCENT))
            .acts_on((
                (id, self.thread.read(Thread::workspace_choice)),
                self.runs_subject(cx),
            ))
            .on_click(cx.listener(|this, ((id, _), _), w, cx| match *id {
                "reply" => {
                    if let Some(request) = this.replying_to(cx) {
                        this.answer(&request, Verdict::Deny, w, cx)
                    }
                }
                "queue" => this.enqueue(w, cx),
                _ => this.submit(w, cx),
            }))
    }

    /// Stop acts on one reply. This count stays the same from the moment its
    /// prompt is sent until it ends, and the next reply has another.
    pub(super) fn finished_turns(&self) -> Serial {
        Serial(self.thread.read(finished))
    }

    /// `small` leaves room for the button that queues a draft or sends a reply.
    fn stop_button(&self, small: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let accent = Rgba::from(ACCENT);
        let waiting = self
            .thread
            .read(|thread| thread.record().session.status() == Status::WaitingOnUser);
        let stopping = self.thread.stopping();
        let moving = !stopping && !waiting && !reduce_motion(cx);
        let square = ui::pt(if small { 8. } else { 10. });
        let name = if stopping { "Stopping" } else { "Stop" };
        round("stop", name, ui::pt(if small { 26. } else { 32. }))
            .bg(ui::HOVER)
            .when(!small && !stopping, |button| {
                let moon = svg()
                    .data(MOON)
                    .absolute()
                    .size(ui::pt(46.))
                    .text_color(accent);
                button.child(
                    div()
                        .absolute()
                        .left(ui::pt(-4.))
                        .top(ui::pt(-4.))
                        .size(ui::pt(40.))
                        .rounded_full()
                        .border_1()
                        .border_color(accent.opacity(0.27))
                        .child(
                            div()
                                .absolute()
                                .left(ui::pt(-4.))
                                .top(ui::pt(-4.))
                                .size(ui::pt(46.))
                                .child(if moving {
                                    moon.with_timed_transformation(
                                        TimedTransformation::rotation(ORBIT, Default::default())
                                            .with_max_fps(30.),
                                    )
                                } else {
                                    moon
                                }),
                        ),
                )
            })
            .child(
                div()
                    .size(square)
                    .rounded(px(2.5))
                    .bg(ui::STRONG)
                    .when(stopping, |square| square.opacity(0.4)),
            )
            .when(!stopping, |button| {
                button
                    .cursor_pointer()
                    .hover(|button| button.bg(ui::SELECTED))
                    .acts_on(self.finished_turns())
                    .on_click(cx.listener(|this, &Serial(turn), _, cx| {
                        // The engine may have gone on to the next reply by now.
                        if this.finished_turns().0 == turn {
                            this.stop(cx);
                        }
                    }))
            })
    }
}

fn finished(thread: &Thread) -> usize {
    let turns = thread.record().session.turns().iter();
    let ended = |turn: &&Arc<Turn>| matches!(turn.state, TurnState::Finished(_));
    turns.filter(ended).count()
}
