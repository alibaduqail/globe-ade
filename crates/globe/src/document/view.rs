use super::{Closed, Document, SaveFile, State};
use crate::{
    glyph,
    press::Serial,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::{
    FocusTrapElement as _,
    input::{Editor, EditorState, RopeExt},
};

impl Document {
    fn revision(&self) -> (EntityId, (Serial, Serial)) {
        (
            self.editor.entity_id(),
            (Serial(self.edits), Serial(self.version)),
        )
    }

    fn header(&self, window: &Window, cx: &Context<Self>) -> Div {
        let path = self.target.workspace.path().join(&self.target.path);
        let name = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let composing = self.editor.read(cx).is_composing();
        let (id, status, colour, blocked) = match &self.state {
            State::Opening(_) => (
                "file-opening",
                "Opening…",
                ui::MUTED,
                Some("Checking the file"),
            ),
            State::Saving(_) => (
                "file-saving",
                "Saving…",
                ui::MUTED,
                Some("Saving this version"),
            ),
            State::Conflict { .. } => (
                "file-review",
                "Review changes",
                ui::WARNING,
                Some("Choose which version to keep"),
            ),
            State::Failed { last: None, .. } => (
                "file-readonly",
                "Read only",
                ui::WARNING,
                Some("This file can’t be edited here"),
            ),
            State::Failed { .. } => (
                "file-blocked",
                "Save blocked",
                ui::DANGER,
                Some("Check the file again first"),
            ),
            State::Ready(_) if composing => (
                "file-dirty",
                "Composing…",
                ui::WARNING,
                Some("Finish composing before saving"),
            ),
            State::Ready(_) if self.dirty(cx) => {
                ("file-dirty", "Unsaved changes", ui::WARNING, None)
            }
            State::Ready(_) => ("file-saved", "Saved", ui::GOOD, Some("No changes to save")),
        };
        let location = ui::path(&path);
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .gap(px(10.))
            .px(px(16.))
            .when(
                cfg!(target_os = "macos") && !window.is_fullscreen(),
                |bar| bar.pl(px(84.)),
            )
            .h(px(56.))
            .border_b_1()
            .border_color(ui::BORDER)
            .child(glyph::COMPOSE.draw(px(16.), ui::MUTED))
            .child(
                ui::said("file-title", Role::Heading, &location)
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
                            .text_ellipsis_middle()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(name),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_ellipsis_start()
                            .text_size(px(12.))
                            .text_color(ui::MUTED)
                            .child(location),
                    ),
            )
            .child(
                ui::said(id, Role::Status, status)
                    .debug_selector(move || id.into())
                    .text_size(px(12.))
                    .flex_shrink_0()
                    .text_color(colour)
                    .child(status),
            )
            .child(
                button("file-save", "Save")
                    .main()
                    .when_some(blocked, |b, why| b.off(why))
                    .acts_on(self.revision())
                    .on_click(cx.listener(|this, _, window, cx| this.save(window, cx))),
            )
            .child(
                button("file-done", "Done")
                    .when(matches!(self.state, State::Saving(_)), |b| {
                        b.off("Wait for the save to finish")
                    })
                    .acts_on(self.revision())
                    .on_click(cx.listener(|this, _, window, cx| this.done(window, cx))),
            )
    }

    fn notice(&self, cx: &Context<Self>) -> Option<Div> {
        let row = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(8.))
            .px(px(16.))
            .py(px(10.))
            .border_b_1()
            .border_color(ui::BORDER)
            .bg(ui::RAISED);
        match &self.state {
            State::Failed { reason, last, .. } => Some(
                row.child(
                    ui::said("file-error", Role::Alert, reason)
                        .debug_selector(|| "file-error".into())
                        .flex_1()
                        .min_w_0()
                        .max_h(px(120.))
                        .overflow_y_scroll()
                        .text_color(ui::DANGER)
                        .child(reason.clone()),
                )
                .when(last.is_some(), |row| {
                    row.child(
                        button("file-retry", "Check again")
                            .acts_on(self.revision())
                            .on_click(cx.listener(|this, _, window, cx| this.read(window, cx))),
                    )
                }),
            ),
            State::Conflict { .. } => {
                let message =
                    "The file changed on disk. Choose Keep mine to review your text before saving.";
                let composing = self.editor.read(cx).is_composing();
                Some(
                    row.child(
                        ui::said("file-conflict", Role::Alert, message)
                            .debug_selector(|| "file-conflict".into())
                            .flex_1()
                            .min_w_0()
                            .text_color(ui::WARNING)
                            .child(message),
                    )
                    .child(
                        button("file-use-disk", "Use disk")
                            .tip("Replace your text with this disk copy. Undo restores your edits.")
                            .when(composing, |b| b.off("Finish composing first"))
                            .acts_on(self.revision())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.resolve(true, window, cx)),
                            ),
                    )
                    .child(
                        button("file-keep-mine", "Keep mine")
                            .tip("Keep your text here. Save writes it to disk.")
                            .when(composing, |b| b.off("Finish composing first"))
                            .acts_on(self.revision())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.resolve(false, window, cx)),
                            ),
                    ),
                )
            }
            _ => None,
        }
    }

    fn pane(&self, editor: &Entity<EditorState>, disk: bool, cx: &Context<Self>) -> Div {
        let (id, title) = if disk {
            ("file-on-disk", "On disk")
        } else {
            ("file-editor", "Your text")
        };
        let readonly = disk || self.state.disk().is_none();
        let label = format!("{title} in {}", self.target.path.display());
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .when(disk, |pane| pane.border_l_1().border_color(ui::BORDER))
            .when(matches!(self.state, State::Conflict { .. }), |pane| {
                let mut bar = div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .h(px(37.))
                    .gap(px(6.))
                    .px(px(12.))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(ui::MUTED)
                    .child(div().flex_1().truncate().child(title));
                if disk && let State::Conflict { first_line, .. } = self.state {
                    let label = match first_line {
                        Some(line) => format!("First difference · Line {line}"),
                        None => "First difference".to_owned(),
                    };
                    bar = bar.child(
                        button("file-first-difference", label)
                            .small()
                            .when(self.editor.read(cx).is_composing(), |b| {
                                b.off("Finish composing first")
                            })
                            .when(!self.dirty(cx), |b| {
                                b.off("The file changed but both texts match")
                            })
                            .acts_on(self.revision())
                            .on_click(cx.listener(|this, _, window, cx| this.jump(window, cx))),
                    );
                }
                pane.child(bar)
            })
            .child(
                div()
                    .debug_selector(move || id.into())
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .p(px(8.))
                    .child(ui::reading(
                        Editor::new(editor)
                            .readonly(readonly)
                            .bordered(false)
                            .h(relative(1.))
                            .font_family(ui::code(cx))
                            .text_size(ui::pt(13.))
                            .aria_label(label),
                    )),
            )
    }

    fn footer(&self, cx: &Context<Self>) -> Div {
        let lines = self.editor.read(cx).text().lines_len();
        let total = if lines == 1 {
            "1 line".into()
        } else {
            format!("{} lines", crate::files::count(lines))
        };
        div()
            .flex()
            .items_center()
            .flex_shrink_0()
            .h(px(42.))
            .gap(px(8.))
            .px(px(16.))
            .border_t_1()
            .border_color(ui::BORDER)
            .child(
                div()
                    .flex_1()
                    .text_size(px(12.))
                    .text_color(ui::MUTED)
                    .child(total),
            )
            .child(
                button("file-copy", "Copy text")
                    .small()
                    .name("Copy all of your text")
                    .acts_on(self.revision())
                    .on_click(cx.listener(|this, _, _, cx| {
                        let text = this.editor.read(cx).text().to_string();
                        cx.write_to_clipboard(ClipboardItem::new_string(text));
                    })),
            )
            .child(
                button("file-find", "Find")
                    .small()
                    .acts_on(self.editor.entity_id())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.editor.focus_handle(cx).focus(window, cx);
                        this.editor
                            .update(cx, |editor, cx| editor.open_search(false, cx));
                    })),
            )
            .child(
                button("file-wrap", "Wrap lines")
                    .small()
                    .selected(self.wrap)
                    .acts_on(self.editor.entity_id())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.wrap = !this.wrap;
                        let wrap = this.wrap;
                        this.editor
                            .update(cx, |editor, cx| editor.set_soft_wrap(wrap, window, cx));
                        if let State::Conflict { other, .. } = &this.state {
                            other.update(cx, |editor, cx| editor.set_soft_wrap(wrap, window, cx));
                        }
                        cx.notify();
                    })),
            )
    }

    fn confirmation(&self, cx: &Context<Self>) -> Option<Deferred> {
        let focus = self.confirm.as_ref()?;
        let title = "Discard your changes?";
        let card = div()
            .id("file-confirm")
            .role(Role::AlertDialog)
            .aria_label(title)
            .track_focus(focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.keep_editing(window, cx);
                }
                cx.stop_propagation();
            }))
            .w(px(380.))
            .max_w(relative(0.92))
            .flex()
            .flex_col()
            .p(px(22.))
            .gap(px(12.))
            .bg(ui::RAISED)
            .shadow_lg()
            .rounded(px(14.))
            .border_1()
            .border_color(ui::BORDER)
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(17.))
                    .child(title),
            )
            .child(
                div()
                    .truncate()
                    .text_ellipsis_start()
                    .text_color(ui::TEXT)
                    .child(self.target.path.display().to_string()),
            )
            .child("Closing now will lose your unsaved text.")
            .child(
                div()
                    .mt(px(4.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        button("file-keep-editing", "Keep editing")
                            .main()
                            .acts_on(self.editor.entity_id())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.keep_editing(window, cx)),
                            ),
                    )
                    .child(
                        button("file-discard", "Discard")
                            .danger()
                            .acts_on(self.revision())
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    ),
            )
            .focus_trap("file-confirm-keys", focus);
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
}

impl Render for Document {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.reveal_columns(window, cx);
        // The editor unmarks an IME composition before propagating Escape.
        let composing = self.editor.read(cx).is_composing();
        let editors = div()
            .flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .child(self.pane(&self.editor, false, cx));
        let editors = match &self.state {
            State::Conflict { other, .. } => editors.child(self.pane(other, true, cx)),
            _ => editors,
        };
        div()
            .id("workspace-editor")
            .debug_selector(|| "workspace-editor".into())
            .key_context("WorkspaceEditor")
            .role(Role::Group)
            .aria_label("Workspace file editor")
            .track_focus(&self.focus)
            .capture_action(cx.listener(|this, _: &SaveFile, window, cx| {
                cx.stop_propagation();
                this.save(window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    if this.confirm.is_some() {
                        this.keep_editing(window, cx);
                    } else if this.editor.read(cx).search_session().open {
                        this.editor.update(cx, |editor, cx| editor.close_search(cx));
                        this.editor.focus_handle(cx).focus(window, cx);
                    } else if !composing {
                        this.done(window, cx);
                    }
                }
            }))
            .size_full()
            .relative()
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(ui::CARD)
            .text_color(ui::STRONG)
            .text_size(px(13.))
            .child(self.header(window, cx))
            .children(self.notice(cx))
            .child(editors)
            .child(self.footer(cx))
            .children(self.confirmation(cx))
    }
}
