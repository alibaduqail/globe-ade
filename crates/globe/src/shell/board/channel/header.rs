use super::{Agent, Channel, Fixed, Go, Place, Serial, button, models, post, rows, ui};
use crate::glyph;
use gpui::{prelude::*, *};

impl Channel {
    pub(super) fn header(&self, cx: &mut Context<Self>) -> Div {
        let bar = div()
            .flex_shrink_0()
            .border_b_1()
            .border_color(ui::BORDER)
            .px(px(18.))
            .flex();
        let board = self.board.read(cx);
        let id = match self.place {
            Place::Task(id) => id,
            Place::Main => {
                let running =
                    |state: &globe_engine::board::State| state.running.contains(&Agent::Main);
                let working = board.state().is_some_and(running);
                let model = models::name(&board.team().main.model, cx);
                return bar
                    .h(ui::HEADER)
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(15.))
                            .child("Main chat"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "main-status".into())
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(12.))
                            .text_color(ui::MUTED)
                            .child(post::dot(working))
                            .child(post::who(board, Agent::Main))
                            .child(div().flex_shrink_0().child(format!(
                                "· {model} · {}",
                                if working { "working" } else { "idle" }
                            ))),
                    )
                    .child(div().flex_1())
                    .when(
                        board.online() && board.state().is_some_and(|s| !s.paused && s.last > 0),
                        |bar| {
                            bar.child(
                                button("board-pause", "Pause")
                                    .small()
                                    .quiet()
                                    .acts_on(Fixed)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.board.update(cx, |board, _| board.pause())
                                    })),
                            )
                        },
                    )
                    .child(self.pin_button(cx));
            }
        };
        let Some(task) = board.task(id) else {
            return bar.h(ui::HEADER);
        };
        let title = globe_core::readable::visible(&task.title).into_owned();
        let open = task.state.open();
        let working = board
            .state()
            .is_some_and(|state| state.running.contains(&Agent::Task(id)));
        let name = Self::reader(board, self.place);
        let actions = if self.asks_to_drop && open {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(12.))
                        .text_color(ui::WARNING)
                        .child(if task.cloud.is_some() {
                            format!(
                                "Stop sending updates to {name}? Copies already shared can remain."
                            )
                        } else {
                            format!("{name} gets no more turns for it. Its branch stays.")
                        }),
                )
                .child(
                    button("drop-yes", "Drop it")
                        .small()
                        .danger()
                        .acts_on(Serial(id.0 as usize))
                        .on_click(cx.listener(|this, _, _, cx| this.drop_task(cx))),
                )
                .child(
                    button("drop-no", "Keep it")
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.asks_to_drop = false;
                            cx.notify();
                        })),
                )
        } else {
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(6.))
                .child(
                    // The buttons go below before the agent's name is cut.
                    div()
                        .flex_auto()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(px(12.))
                        .text_color(ui::MUTED)
                        .child(post::state_dot(task.state, working))
                        .child(
                            div()
                                .debug_selector(|| "task-state".into())
                                .min_w_0()
                                .flex()
                                .gap(px(6.))
                                .child(post::who(board, Agent::Task(id)))
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .child(format!("· {}", rows::doing(board, id, task))),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .when(task.state == super::TaskState::Blocked, |row| {
                            row.child(
                                button("retry-task", "Ask to retry")
                                    .small()
                                    .tip("Review a retry request to the main agent")
                                    .acts_on(Serial(id.0 as usize))
                                    .on_click(
                                        cx.listener(move |_, _, _, cx| cx.emit(Go::Retry(id))),
                                    ),
                            )
                        })
                        .when_some(
                            task.thread.clone().filter(|_| task.cloud.is_none()),
                            |row, thread| {
                                row.child(
                                    button("open-task-chat", "Open chat")
                                        .small()
                                        .acts_on(thread)
                                        .on_click(cx.listener(|_, thread: &String, _, cx| {
                                            cx.emit(Go::Thread(thread.clone()));
                                        })),
                                )
                            },
                        )
                        .when(open, |row| {
                            let dropping = board.dropping(id);
                            row.child(
                                button(
                                    "drop-task",
                                    if dropping { "Dropping…" } else { "Drop task" },
                                )
                                .small()
                                .when(dropping, |button| button.off("The task is being dropped"))
                                .acts_on(Serial(id.0 as usize))
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.asks_to_drop = true;
                                        cx.notify();
                                    },
                                )),
                            )
                        }),
                )
        };
        let branch = task
            .place
            .as_ref()
            .filter(|_| task.cloud.is_none())
            .map(|(branch, _)| {
                let branch = globe_core::readable::visible(branch).into_owned();
                div()
                    .debug_selector(|| "task-branch".into())
                    .truncate()
                    .text_size(px(12.))
                    .text_color(ui::MUTED)
                    .child(format!("On branch {branch}"))
            });
        bar.flex_col()
            .gap(px(7.))
            .py(px(10.))
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.))
                    .child(
                        button("task-back", "Back")
                            .small()
                            .quiet()
                            .icon(glyph::BACK)
                            .acts_on(Fixed)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Go::Back))),
                    )
                    .child(
                        div()
                            .debug_selector(|| "task-title".into())
                            .flex_1()
                            .min_w_0()
                            .line_clamp(2)
                            .pt(px(2.))
                            .text_size(px(14.))
                            .line_height(px(19.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(self.pin_button(cx)),
            )
            .children(branch)
            .child(actions)
    }
}
