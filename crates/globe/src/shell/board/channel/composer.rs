use super::{
    Channel, Enter, Fixed, IndentInline, Instruct, OutdentInline, Place, Textarea, question, rows,
    ui,
};
use crate::press::Press;
use gpui::{prelude::*, *};

impl Channel {
    pub(super) fn composer(&mut self, cx: &mut Context<Self>) -> Div {
        let foot = div()
            .flex_shrink_0()
            .px(px(16.))
            .pb(px(16.))
            .pt(px(4.))
            .flex()
            .flex_col()
            .gap(px(8.));
        let note = |id: &'static str, text: String| {
            div()
                .debug_selector(move || id.into())
                .text_size(ui::pt(12.))
                .line_height(ui::pt(17.))
                .text_color(ui::MUTED)
                .child(text)
        };
        let refused = self.refusal(cx).map(|why| {
            div()
                .id("board-refused")
                .debug_selector(|| "board-refused".into())
                .role(Role::Status)
                .max_h(px(68.))
                .overflow_y_scroll()
                .text_size(ui::pt(13.))
                .text_color(ui::DANGER)
                .child(why)
        });
        let board = self.board.read(cx);
        if let Place::Task(id) = self.place
            && let Some(task) = board.task(id)
            && !task.state.open()
        {
            let how = rows::state_name(task.state).to_lowercase();
            return foot.children(refused).child(note(
                "task-closed",
                format!(
                    "This task is {how}, so nobody reads it any more. Write in Main Chat instead."
                ),
            ));
        }
        let paused = board.state().is_some_and(|state| state.paused) && self.place == Place::Main;
        let typed = !self.draft.read(cx).value().trim().is_empty();
        let sending = self.sending.is_some();
        let ready = typed && !sending && self.can_write(cx);
        let name = Self::reader(board, self.place);
        let send = div()
            .id("board-send")
            .debug_selector(|| "board-send".into())
            .role(Role::Button)
            .aria_label("Send")
            .tab_index(0)
            .focus_visible(|s| s.border_2().border_color(white()))
            .size(ui::pt(28.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .rounded_full()
            .bg(ui::ACCENT)
            .when(!ready, |button| button.opacity(0.35))
            .when(ready, |button| {
                button.cursor_pointer().hover(|button| button.opacity(0.85))
            })
            .child(
                svg()
                    .data(crate::chat::composer::ARROW)
                    .size(ui::pt(14.))
                    .text_color(ui::ON_ACCENT),
            )
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, w, cx| this.send(w, cx)));
        let instructions = (!self.instructions.is_empty()).then(|| {
            let answer = cx.listener(|_, answer: &bool, _, cx| cx.emit(Instruct(*answer)));
            let note = " Your answer counts for every agent of the space. A Codex thread keeps what it started with.";
            question(&self.instructions, note, None, answer)
        });
        foot.children(refused)
            .children(instructions)
            .children(self.reply_banner(cx))
            .when(paused, |foot| {
                foot.child(note(
                    "board-paused",
                    "Paused. No agent starts a turn until you write something.".into(),
                ))
            })
            .child(
                div()
                    .debug_selector(|| "board-composer".into())
                    // The text box passes on the Enter that sends.
                    .on_action(|_: &Enter, _, _| {})
                    // Tab leaves the box, as in any chat.
                    .capture_action(cx.listener(|_, _: &IndentInline, window, cx| {
                        cx.stop_propagation();
                        window.focus_next(cx);
                    }))
                    .capture_action(cx.listener(|_, _: &OutdentInline, window, cx| {
                        cx.stop_propagation();
                        window.focus_prev(cx);
                    }))
                    .flex()
                    .items_end()
                    .gap(px(10.))
                    .border_1()
                    .border_color(ui::BORDER)
                    .rounded(px(14.))
                    .bg(ui::RAISED)
                    .pl(px(12.))
                    .pr(px(9.))
                    .py(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pb(px(2.))
                            .when(sending, |text| text.opacity(0.55))
                            .child(
                                Textarea::new(&self.draft)
                                    .appearance(false)
                                    .bordered(false)
                                    .aria_label(format!("Message {name}"))
                                    .w_full()
                                    .text_size(ui::pt(14.)),
                            ),
                    )
                    .child(send),
            )
    }
}
