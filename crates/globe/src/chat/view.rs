use super::{Chat, Page};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, Textarea};

pub(super) fn button(name: &'static str, title: &'static str) -> Stateful<Div> {
    div()
        .id(name)
        .debug_selector(move || name.into())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .h(px(29.))
        .px(px(11.))
        .rounded(px(8.))
        .text_size(px(13.))
        .cursor_pointer()
        .text_color(rgb(0xdddce5))
        .bg(rgba(0xffffff0c))
        .hover(|s| s.opacity(0.8))
        .child(title)
}

impl Chat {
    fn header(&self, cx: &mut Context<Self>) -> Div {
        let bar = div()
            .h(px(53.))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgba(0xffffff13))
            .flex()
            .items_center()
            .gap(px(8.))
            .pl(px(21.))
            .pr(px(14.))
            .text_size(px(13.));
        if let Some(input) = &self.rename {
            return bar
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                    if event.keystroke.key == "escape" {
                        this.finish_rename(false, w, cx);
                    }
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Input::new(input).aria_label("Thread name")),
                )
                .child(
                    button("rename-cancel", "Cancel")
                        .on_click(cx.listener(|this, _, w, cx| this.finish_rename(false, w, cx))),
                )
                .child(
                    button("rename-save", "Save")
                        .on_click(cx.listener(|this, _, w, cx| this.finish_rename(true, w, cx))),
                );
        }
        let project = self
            .record
            .project
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let title = self.record.title.clone();
        bar.on_mouse_down(MouseButton::Left, |e, w, _| {
            if e.click_count == 2 {
                w.zoom_window()
            }
        })
        .child(
            container_query(move |size, _, _| {
                div()
                    .size_full()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    // A narrow split pane has no room for both names.
                    .when(size.width >= px(240.), |s| {
                        s.child(
                            div()
                                .truncate()
                                .max_w(relative(0.4))
                                .text_color(rgb(0xaaa7b7))
                                .child(project.clone()),
                        )
                        .child(div().text_color(rgb(0x888593)).child("/"))
                    })
                    .child(
                        div()
                            .debug_selector(|| "thread-title".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title.clone()),
                    )
            })
            .flex_1()
            .w(px(0.))
            .h_full(),
        )
        .when(self.open() && self.checkout.preparing.is_none(), |bar| {
            bar.child(
                button("pin", if self.pinned() { "Unpin" } else { "Pin" })
                    .when(self.pinned(), |b| b.text_color(rgb(0xd5c0ff)))
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_pin(cx))),
            )
        })
        .child(
            button("rename", "Rename").on_click(cx.listener(|this, _, w, cx| {
                if this.checkout.preparing.is_none() {
                    this.start_rename(w, cx);
                }
            })),
        )
        .when(self.can_settle(), |s| {
            let title = if self.settled() { "Reopen" } else { "Settle" };
            s.child(
                button("settle", title)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_settled(cx))),
            )
        })
        .when(!self.busy(), |s| {
            s.child(
                button(
                    "archive",
                    if self.archived() {
                        "Restore"
                    } else {
                        "Archive"
                    },
                )
                .on_click(cx.listener(|this, _, w, cx| this.toggle_archive(w, cx))),
            )
        })
    }

    fn welcome(&self) -> Div {
        div()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(10.))
            .child(
                div()
                    .text_color(rgb(0xb6abdf))
                    .text_size(px(13.))
                    .font_weight(FontWeight::MEDIUM)
                    .child(self.model().provider.name()),
            )
            .child(
                div()
                    .text_size(px(28.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("What are we working on?"),
            )
            .child(div().text_size(px(13.)).text_color(rgb(0xaaa7b7)).child(
                if self.record.worktree.is_some() {
                    "The agent will work on this thread’s branch in its own folder."
                } else if self.checkout.repository {
                    "Sending or opening a tool creates an isolated branch from HEAD. Uncommitted edits stay here."
                } else {
                    "The agent can read and change files directly in this folder."
                },
            ))
            .child(
                div()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(rgb(0xaaa7b7))
                    .child(self.working_directory().display().to_string()),
            )
    }

    fn composer(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let draft = self.draft(window, cx);
        let busy = self.busy();
        let state = self.state();
        let (state, color) = (state.label(), state.color());
        let action = if busy {
            button("stop", if self.stopping { "Stopping…" } else { "Stop" })
                .bg(rgb(0x6e3e46))
                .on_click(cx.listener(|this, _, _, cx| this.stop(cx)))
        } else {
            button("send", "Send  ↑")
                .bg(rgb(0xd5cafc))
                .text_color(rgb(0x231b34))
                .font_weight(FontWeight::SEMIBOLD)
                .on_click(cx.listener(|this, _, w, cx| this.submit(w, cx)))
        };
        let root = div()
            .debug_selector(|| "composer".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .border_1()
            .border_color(rgba(0xffffff22))
            .rounded(px(16.))
            .bg(rgb(0x26262c))
            .px(px(14.))
            .py(px(12.))
            .gap(px(9.))
            .children(self.queue_bar(cx))
            .children(self.effort_bar(cx));
        self.with_mentions(root, cx)
            .child(
                Textarea::new(&draft)
                    .appearance(false)
                    .bordered(false)
                    .aria_label("Message agent")
                    .w_full()
                    .text_size(px(15.)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(12.))
                    .child(self.selector(cx))
                    .child(self.effort_button(cx))
                    .child(
                        button("attach", "Attach text")
                            .px(px(7.))
                            .text_size(px(12.))
                            .on_click(cx.listener(|this, _, w, cx| this.attach_text(w, cx))),
                    )
                    .when(busy, |s| {
                        s.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(rgb(color))
                                .child(state),
                        )
                    })
                    .when(
                        self.can_queue()
                            && self.replying_to(cx).is_none()
                            && !draft.read(cx).value().trim().is_empty(),
                        |s| {
                            s.child(
                                button("queue", "Queue")
                                    .px(px(7.))
                                    .on_click(cx.listener(|this, _, w, cx| this.enqueue(w, cx))),
                            )
                        },
                    )
                    .child(
                        container_query(move |size, _, _| {
                            let hint = if busy || size.width < px(48.) {
                                ""
                            } else if size.width < px(222.) {
                                "@ files"
                            } else {
                                "@ files · Shift + Enter for a new line"
                            };
                            div()
                                .w_full()
                                .text_right()
                                .text_size(px(12.))
                                .text_color(rgb(0xaaa7b7))
                                .child(hint)
                        })
                        .flex_1()
                        .w(px(0.))
                        .h(px(18.)),
                    )
                    .child(action),
            )
    }
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.draft(window, cx);
        match &self.checkout.page {
            Page::Review(view) => return div().size_full().child(view.clone()),
            Page::Setup(form) => return self.setup_view(form, cx),
            Page::Loading(focus) => {
                return div()
                    .track_focus(focus)
                    .size_full()
                    .flex()
                    .justify_center()
                    .items_center()
                    .text_color(rgb(0xaaa7b7))
                    .gap(px(16.))
                    .child("Reading branches…")
                    .child(
                        button("git-cancel-setup", "Cancel")
                            .on_click(cx.listener(|this, _, w, cx| this.back_to_chat(w, cx))),
                    );
            }
            Page::Chat => {}
        }
        if let Some(tool) = self.tool_view() {
            let pane = div()
                .size_full()
                .flex()
                .flex_col()
                .child(self.tool_bar(cx))
                .child(tool);
            if !self.tools.docked {
                return pane;
            }
            let chat = self.conversation(window, cx, false);
            return crate::split::pair("chat-tool-split", chat, pane);
        }
        self.conversation(window, cx, true)
    }
}

impl Chat {
    fn conversation(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        show_tools: bool,
    ) -> Div {
        let empty = self.record.session.turns().is_empty();
        if self.needs_sync && !empty {
            self.live.update(cx, |live, cx| {
                live.sync(&self.record.session, &self.record.sources, cx)
            });
            self.needs_sync = false;
        }
        let inset = if window.viewport_size().width < px(900.) {
            px(14.)
        } else {
            px(30.)
        };
        // The transcript runs to the edge of the pane, where its map is.
        let mut body = div()
            .flex()
            .flex_col()
            .when(empty, |body| body.flex_1().min_h_0())
            .w_full()
            .max_w(px(900.))
            .px(inset)
            .pb(inset)
            .gap(px(10.));
        if empty {
            body = body.child(self.welcome());
        }
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .id("error")
                    .max_h(px(65.))
                    .overflow_y_scroll()
                    .text_size(px(13.))
                    .text_color(rgb(0xffafa8))
                    .child(error.clone()),
            );
        }
        if self.save_error {
            body = body.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(13.))
                    .text_color(rgb(0xffafa8))
                    .child("Couldn’t save thread.")
                    .child(
                        button("retry", "Retry")
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                    ),
            );
        }
        if self.archived() {
            body = body.child(
                div()
                    .text_center()
                    .text_color(rgb(0xbab6ca))
                    .text_size(px(13.))
                    .child("Archived · Restore this thread to continue."),
            );
        } else {
            if let Some(request) = self.request_panel(window, cx) {
                body = body.child(request);
            }
            if self.settled() && !self.busy() {
                body = body.child(
                    div()
                        .debug_selector(|| "settled-note".into())
                        .text_center()
                        .text_color(rgb(0xbab6ca))
                        .text_size(px(13.))
                        .child("Settled · Your next message reopens this thread."),
                );
            }
            body = body
                .children(self.handoff_bar(cx))
                .child(self.composer(window, cx));
        }
        div()
            .size_full()
            .flex()
            .flex_col()
            .relative()
            .child(self.header(cx))
            .when(show_tools && !self.archived(), |root| {
                root.child(self.tool_bar(cx))
            })
            .children(self.checkout_bar(cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .flex_1()
                    .min_h_0()
                    .when(!empty, |el| {
                        el.child(div().w_full().flex_1().min_h_0().child(self.live.clone()))
                    })
                    .child(body),
            )
            .when_some(self.picker.as_ref(), |root, picker| {
                root.child(self.model_overlay(picker, cx))
            })
    }
}
