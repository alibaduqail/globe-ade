use super::{
    Channel, Enter, Fixed, IndentInline, Instruct, OutdentInline, Place, Textarea, question, rows,
    ui,
};
use crate::{press::Press, shell::team::cloud};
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
                format!("This task is {how}. Continue in Main chat."),
            ));
        }
        if board.online()
            && let Place::Task(id) = self.place
            && board.task(id).is_some_and(|task| task.cloud.is_some())
            && !self.can_write(cx)
        {
            return foot.children(refused).child(note(
                "cloud-unavailable",
                "This task’s assistant is unavailable. Check Board settings or continue in Main chat.".into(),
            ));
        }
        if let Some(preview) = &self.preview
            && board.online()
        {
            let text = globe_core::readable::visible(&preview.text).into_owned();
            let recipients = super::super::recipients(&preview.team);
            let name = Self::reader(board, self.place);
            let cloud_seats = preview
                .cloud
                .as_ref()
                .map_or(preview.team.cloud.as_slice(), std::slice::from_ref);
            return foot
                .child(
                    div()
                        .text_size(ui::pt(14.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Send to {name}?")),
                )
                .child(
                    div()
                        .id("share-preview")
                        .max_h(px(156.))
                        .overflow_y_scroll()
                        .text_size(ui::pt(13.))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(div().text_color(ui::MUTED).child(format!(
                            "Board agents may share task details with {recipients}."
                        )))
                        .when(!cloud_seats.is_empty(), |panel| {
                            panel.child(
                                note("board-cloud-sharing", cloud::disclosure(cloud_seats))
                                    .text_color(ui::WARNING),
                            )
                        })
                        .child(div().p(px(8.)).bg(ui::RAISED).rounded(px(8.)).child(text))
                        .when(!preview.memory.is_empty(), |s| {
                            s.child(
                                div()
                                    .text_color(ui::MUTED)
                                    .child("Project memory for local board agents"),
                            )
                            .child(globe_core::readable::visible(&preview.memory).into_owned())
                        }),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(super::button("board-edit", "Edit").acts_on(Fixed).on_click(
                            cx.listener(|this, _, w, cx| {
                                this.preview = None;
                                this.focus(w, cx);
                                cx.notify();
                            }),
                        ))
                        .child(
                            super::button("board-confirm", "Send")
                                .main()
                                .acts_on(preview.text.clone())
                                .on_click(cx.listener(|this, _, w, cx| this.submit(true, w, cx))),
                        ),
                );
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
            .child(crate::glyph::UP.draw(ui::pt(14.), ui::ON_ACCENT))
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, w, cx| this.send(w, cx)));
        let instructions = (!self.instructions.is_empty()).then(|| {
            let answer = cx.listener(|_, answer: &bool, _, cx| cx.emit(Instruct(*answer)));
            let note = " Your answer counts for every agent of the space. A Codex thread keeps what it started with.";
            question(&self.instructions, note, None, answer)
        });
        foot.children(refused)
            .when(!board.online() && board.state().is_some(), |foot| {
                foot.child(note(
                    "board-disconnected",
                    "Disconnected. You can keep typing while Globe reconnects.".into(),
                ))
            })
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
