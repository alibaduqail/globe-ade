use super::{Document, Server, State};
use crate::{
    document::SaveFile,
    press::Serial,
    shell::{CloseWindow, leave},
    ui::{self, button, pt},
};
use globe_core::readable::visible;
use gpui::{prelude::*, *};
use gpui_component::{
    FocusTrapElement as _,
    input::{Editor, EditorState},
};
use t3_client::{Error, Read};

impl Document {
    fn key(&self) -> (EntityId, Serial) {
        (self.input.entity_id(), Serial(self.revision))
    }

    fn header(&self, server: &Server, window: &Window, cx: &Context<Server>) -> Div {
        let (id, status, colour, blocked) = match self.state {
            State::Saving(..) => (
                "remote-file-saving",
                "Saving…",
                ui::MUTED,
                Some("Wait for the server"),
            ),
            State::Reading => (
                "remote-file-reading",
                "Reading…",
                ui::MUTED,
                Some("Wait for the server copy"),
            ),
            State::Review(..) => (
                "remote-file-review",
                "Review changes",
                ui::WARNING,
                Some("Choose which version to keep"),
            ),
            State::Blocked(Error::FileChanged) => (
                "remote-file-conflict",
                "File changed",
                ui::WARNING,
                Some("Review the server copy first"),
            ),
            State::Blocked(_) => (
                "remote-file-blocked",
                "Save blocked",
                ui::DANGER,
                Some("Check the server copy first"),
            ),
            State::Invalid(_) => (
                "remote-file-invalid",
                "Unsaved changes",
                ui::DANGER,
                Some("Correct the text before saving"),
            ),
            State::Ready if self.input.read(cx).is_composing() => (
                "remote-file-dirty",
                "Composing…",
                ui::WARNING,
                Some("Finish composing first"),
            ),
            State::Ready if self.dirty(cx) => {
                ("remote-file-dirty", "Unsaved changes", ui::WARNING, None)
            }
            State::Ready => (
                "remote-file-saved",
                "Saved",
                ui::GOOD,
                Some("No changes to save"),
            ),
        };
        let Read::Open(path) = &self.target.operation else {
            return div();
        };
        let server_name = server
            .config
            .as_ref()
            .filter(|c| c.environment_id == self.environment && !c.label.trim().is_empty())
            .map_or("Server", |c| c.label.as_str());
        let checkout = &self.target.checkout;
        let branch = checkout
            .branch
            .as_deref()
            .map_or_else(String::new, |b| format!("  ·  {}", visible(b)));
        let location = format!(
            "{}{}  ·  {}",
            visible(server_name),
            branch,
            visible(&checkout.cwd)
        );
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(8.))
            .px(px(16.))
            .when(
                cfg!(target_os = "macos") && !window.is_fullscreen(),
                |bar| bar.pl(px(84.)),
            )
            .h(pt(56.))
            .border_b_1()
            .border_color(ui::BORDER)
            .child(
                ui::said("remote-file-title", Role::Heading, &visible(path))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, |event, window, _| {
                        if event.click_count == 2 {
                            window.zoom_window();
                        } else {
                            window.start_window_move();
                        }
                    })
                    .child(
                        div()
                            .truncate()
                            .text_ellipsis_start()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(visible(path).into_owned()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_ellipsis_start()
                            .text_size(pt(12.))
                            .text_color(ui::MUTED)
                            .child(location),
                    ),
            )
            .child(
                ui::said(id, Role::Status, status)
                    .debug_selector(move || id.into())
                    .text_size(pt(12.))
                    .text_color(colour)
                    .child(status),
            )
            .child(
                button("remote-file-save", "Save")
                    .main()
                    .when_some(blocked, ui::Button::off)
                    .acts_on(self.key())
                    .on_click(cx.listener(|s, _, _, cx| s.save_file(cx))),
            )
            .child(
                button("remote-file-done", "Done")
                    .when(matches!(self.state, State::Saving(..)), |b| {
                        b.off("Wait for the save to finish")
                    })
                    .acts_on(self.key())
                    .on_click(cx.listener(|s, _, w, cx| {
                        s.finish_edit(w, cx);
                    })),
            )
    }

    fn notice(&self, server: &Server, cx: &Context<Server>) -> Option<Div> {
        let row = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .px(px(16.))
            .py(px(10.))
            .bg(ui::RAISED)
            .border_b_1()
            .border_color(ui::BORDER);
        let message = |text: String| {
            ui::said("remote-file-notice", Role::Alert, &text)
                .flex_1()
                .min_w_0()
                .text_color(ui::WARNING)
                .child(text)
        };
        match self.state {
            State::Invalid(error) => Some(row.child(message(error.to_string()))),
            State::Blocked(error) => {
                let reason = server_check_message(self.check(server).err(), error);
                let row = row.child(message(reason));
                if server.link.is_none() {
                    let row = row.when(server.retry.active() && !server.retry.opening(), |row| {
                        row.child(
                            button("remote-file-retry", "Retry now")
                                .acts_on(self.key())
                                .on_click(cx.listener(|s, _, w, cx| s.retry_now(w, cx))),
                        )
                    });
                    Some(
                        row.child(
                            button(
                                "remote-file-reconnect",
                                if server.retry.active() {
                                    "Sign in"
                                } else {
                                    "Reconnect"
                                },
                            )
                            .acts_on(self.key())
                            .on_click(cx.listener(|s, _, w, cx| s.reconnect_editor(true, w, cx))),
                        ),
                    )
                } else {
                    Some(row.when(self.check(server).is_ok(), |row| {
                        row.child(
                            button("remote-file-read-latest", "Read latest")
                                .acts_on(self.key())
                                .on_click(cx.listener(|s, _, w, cx| s.read_latest(w, cx))),
                        )
                    }))
                }
            }
            State::Review(ref latest, _) => {
                let composing = self.input.read(cx).is_composing();
                let same = self.input.read(cx).text() == latest.text.as_str();
                Some(
                    row.child(message(if same {
                        "The texts match. Use server to finish reviewing.".into()
                    } else {
                        "Compare both versions before saving.".into()
                    }))
                    .when(!same, |row| {
                        row.child(
                            button("remote-file-difference", "First difference")
                                .when(composing, |b| b.off("Finish composing first"))
                                .acts_on(self.key())
                                .on_click(cx.listener(|s, _, w, cx| s.first_difference(w, cx))),
                        )
                    })
                    .child(
                        button("remote-file-use-server", "Use server")
                            .tip(
                                "Replace your text with the server copy. Undo restores your draft.",
                            )
                            .when(composing, |b| b.off("Finish composing first"))
                            .acts_on(self.key())
                            .on_click(cx.listener(|s, _, w, cx| s.resolve_file(true, w, cx))),
                    )
                    .child(
                        button("remote-file-keep-mine", "Keep mine")
                            .tip("Keep your text for review before saving")
                            .when(composing, |b| b.off("Finish composing first"))
                            .acts_on(self.key())
                            .on_click(cx.listener(|s, _, w, cx| s.resolve_file(false, w, cx))),
                    ),
                )
            }
            _ => None,
        }
    }

    fn pane(&self, input: &Entity<EditorState>, readonly: bool, cx: &Context<Server>) -> Div {
        let latest = input != &self.input;
        let field = input.clone();
        let (id, title) = if latest {
            ("remote-file-latest", "Server copy")
        } else {
            ("remote-file-editor", "Your text")
        };
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .when(latest, |pane| pane.border_l_1().border_color(ui::BORDER))
            .when(matches!(self.state, State::Review(..)), |pane| {
                pane.child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .text_color(ui::MUTED)
                        .child(title),
                )
            })
            .child(
                div()
                    .debug_selector(move || id.into())
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .p(px(8.))
                    .child(ui::reading(
                        Editor::new(input)
                            .readonly(readonly)
                            .on_paste(move |item, window, cx| {
                                if !field.focus_handle(cx).is_focused(window) {
                                    return false;
                                }
                                let Some(text) = item.text().filter(|t| t.contains("\r\n")) else {
                                    return false;
                                };
                                field.update(cx, |input, cx| {
                                    input.replace(text.replace("\r\n", "\n"), window, cx);
                                });
                                true
                            })
                            .bordered(false)
                            .h(relative(1.))
                            .font_family(ui::code(cx))
                            .text_size(pt(13.))
                            .aria_label(title),
                    )),
            )
    }

    fn confirmation(&self, cx: &Context<Server>) -> Option<Deferred> {
        let focus = self.confirm.as_ref()?;
        let title = "Discard your changes?";
        let card = ui::said("remote-file-confirm", Role::AlertDialog, title)
            .track_focus(focus)
            .on_key_down(cx.listener(|s, event: &KeyDownEvent, w, cx| {
                if event.keystroke.key == "escape" {
                    s.keep_editing(w, cx);
                }
                cx.stop_propagation();
            }))
            .w(px(390.))
            .max_w(relative(0.92))
            .p(px(22.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .rounded(px(14.))
            .bg(ui::RAISED)
            .border_1()
            .border_color(ui::BORDER)
            .shadow_lg()
            .child(
                div()
                    .text_size(pt(17.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child("Closing the editor will lose your unsaved text.")
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button("remote-file-keep-editing", "Keep editing")
                            .main()
                            .acts_on(self.input.entity_id())
                            .on_click(cx.listener(|s, _, w, cx| s.keep_editing(w, cx))),
                    )
                    .child(
                        button("remote-file-discard", "Discard")
                            .danger()
                            .acts_on(self.key())
                            .on_click(cx.listener(|s, _, w, cx| s.close_edit(w, cx))),
                    ),
            )
            .focus_trap("remote-file-confirm-keys", focus);
        Some(
            deferred(
                div()
                    .absolute()
                    .inset_0()
                    .occlude()
                    .bg(black().opacity(0.5))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(card),
            )
            .with_priority(3),
        )
    }

    pub(in crate::shell::server) fn view(
        &self,
        server: &Server,
        window: &Window,
        cx: &mut Context<Server>,
    ) -> Div {
        let page = div()
            .size_full()
            .relative()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(ui::CARD)
            .text_color(ui::STRONG)
            .text_size(pt(13.))
            .on_action(|_: &CloseWindow, w, _| leave::close(w));
        if server.reconnecting {
            return page
                .items_center()
                .justify_center()
                .gap(px(12.))
                .p(px(16.))
                .child(if server.link.is_some() {
                    div().text_color(ui::MUTED).child("Reconnecting…")
                } else {
                    server.sign_in(cx)
                })
                .child(
                    button("remote-file-return", "Back to draft")
                        .acts_on(self.input.entity_id())
                        .on_click(cx.listener(|s, _, w, cx| s.reconnect_editor(false, w, cx))),
                );
        }
        let composing = self.input.read(cx).is_composing();
        let readonly = !server
            .config
            .as_ref()
            .is_some_and(|c| c.can_read_files && c.can_write_files);
        let panes = div()
            .flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(self.pane(&self.input, readonly, cx));
        let panes = match &self.state {
            State::Review(_, other) => panes.child(self.pane(other, true, cx)),
            _ => panes,
        };
        page.key_context("WorkspaceEditor")
            .capture_action(cx.listener(|s, _: &SaveFile, _, cx| {
                cx.stop_propagation();
                s.save_file(cx);
            }))
            .on_key_down(cx.listener(move |s, event: &KeyDownEvent, w, cx| {
                if event.keystroke.key != "escape" {
                    return;
                }
                cx.stop_propagation();
                let Some(editor) = &s.editor else { return };
                if editor.confirm.is_some() {
                    s.keep_editing(w, cx);
                } else if editor.input.read(cx).search_session().open {
                    editor.input.update(cx, |input, cx| input.close_search(cx));
                    editor.focus(w, cx);
                } else if !composing {
                    s.finish_edit(w, cx);
                }
            }))
            .child(self.header(server, window, cx))
            .children(self.notice(server, cx))
            .child(panes)
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(pt(42.))
                    .px(px(16.))
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(ui::BORDER)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(pt(12.))
                            .text_color(ui::MUTED)
                            .child("Choose Done to return to the thread."),
                    )
                    .child(
                        button("remote-file-copy-draft", "Copy text")
                            .small()
                            .name("Copy all of your text")
                            .acts_on(self.key())
                            .on_click(cx.listener(|s, _, _, cx| {
                                if let Some(editor) = &s.editor {
                                    let text = editor.input.read(cx).text().to_string();
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }
                            })),
                    ),
            )
            .children(self.confirmation(cx))
    }
}

fn server_check_message(unavailable: Option<Error>, error: Error) -> String {
    match unavailable {
        Some(Error::Closed) => {
            "Disconnected. Copy your text or reconnect to check the server copy."
        }
        Some(Error::PermissionDenied) => "File access changed. Copy your text before closing.",
        Some(_) => "This thread’s folder changed. Copy your text before closing.",
        None => match error {
            Error::FileChanged => {
                "The file changed on the server. Read the latest copy before saving."
            }
            Error::InvalidFile => {
                "The server copy can’t be edited here. Copy your text before closing."
            }
            Error::Rejected => {
                "The server refused the save. Check the server copy before trying again."
            }
            _ => "Check the latest server copy before saving. Your draft is still here.",
        },
    }
    .to_owned()
}
