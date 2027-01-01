use super::*;
use crate::{
    press::Serial,
    ui::{self, button},
};

const EXPORT: &str = "After the reply finishes, enable “Share history with providers and tools” above the composer. Review the messages, unpushed commits and working files before saving. The file is unencrypted.";
const IMPORT: &str = "Review a file from another computer. Globe creates a separate branch and checkout. No agent starts.";
const READ_MORE: &str = "Scroll to the end to review all the text.";
const NO_HOST: &str = "Waiting for the local Globe host.";

fn column() -> Div {
    div().w_full().flex().flex_col().gap(px(10.))
}

fn row() -> Div {
    div().flex().flex_wrap().items_center().gap(px(6.))
}

fn hint(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(ui::MUTED)
        .child(text.into())
}

fn card() -> Div {
    column().rounded(px(12.)).p(px(16.)).bg(ui::RAISED)
}

fn heading(text: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text.into())
}

/// The whole text, in blocks, for the eye and for a screen reader.
fn text(id: &'static str, blocks: &[SharedString], cx: &App) -> Div {
    column()
        .gap(px(12.))
        .rounded(px(8.))
        .p(px(12.))
        .bg(ui::SUNKEN)
        .font_family(ui::code(cx))
        .text_size(px(13.))
        .line_height(px(19.))
        .whitespace_normal()
        .children(blocks.iter().enumerate().map(|(index, block)| {
            div()
                .id((id, index))
                .role(Role::Label)
                .aria_label(block.clone())
                .w_full()
                .child(block.clone())
        }))
}

impl Shell {
    pub(in crate::shell) fn moves_view(&self, cx: &mut Context<Self>) -> Div {
        match &self.moves.step {
            Step::Review(review) => return self.move_review(review, cx),
            Step::Finishing { way, .. } => {
                let status = match way {
                    Way::Export => "Writing the move file…",
                    Way::Import => "Importing the conversation…",
                };
                return column().child(
                    card().child(ui::said("move-status", Role::Status, status).child(status)),
                );
            }
            Step::Done(way, receipt) => return self.move_receipt(*way, receipt, cx),
            _ => {}
        }
        let panel = column().gap(px(14.)).when_some(
            match &self.moves.step {
                Step::Failed(error) => Some(error),
                _ => None,
            },
            |d, error| {
                d.child(
                    ui::said("move-error", Role::Alert, error)
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(ui::DANGER)
                        .child(error.clone()),
                )
            },
        );
        if let Err(reason) = policy::current().require(Capability::LinkedEnvironments) {
            return panel.child(hint(reason));
        }
        let Some(target) = self.current_move_target(cx) else {
            return panel.child(hint(
                "Open a local project to move one of its conversations.",
            ));
        };
        let busy = matches!(self.moves.step, Step::Busy { .. });
        let host = self.host.share_address().is_some();
        let revision = Serial(self.moves.serial);
        let choose = |id: &'static str, label: &'static str, way: Way| {
            button(id, label)
                .main()
                .when(busy, |b| b.off("Another file is being checked."))
                .when(!host, |b| b.off(NO_HOST))
                .acts_on(revision)
                .on_click(cx.listener(move |s, revision: &Serial, _, cx| {
                    if s.moves.serial == revision.0 {
                        s.choose_move_file(way, cx);
                    }
                }))
        };
        let export = match &target.chat {
            Some(chat) => card()
                .child(heading("Export this conversation"))
                .child(div().truncate().child(if chat.title.is_empty() {
                    "Untitled conversation".to_owned()
                } else {
                    chat.title.clone()
                }))
                .child(hint(EXPORT))
                .child(row().child(choose("move-export", "Export to file…", Way::Export))),
            None => card()
                .child(heading("Export a conversation"))
                .child(hint("Open the conversation in this project first.")),
        };
        let import = card()
            .child(heading(format!("Import into {}", target.name)))
            .child(hint(ui::path(&target.root)))
            .child(hint(IMPORT))
            .child(row().child(choose("move-import", "Import file…", Way::Import)));
        panel
            .when(busy, |d| {
                let status = "Waiting for a file or the local Globe host…";
                d.child(ui::said("move-status", Role::Status, status).child(hint(status)))
            })
            .child(export)
            .child(import)
    }

    fn move_review(&self, review: &Review, cx: &mut Context<Self>) -> Div {
        let serial = Serial(review.job.serial);
        let read = review.read.clone();
        let (title, confirm) = match review.job.way {
            Way::Export => ("Review the export", "Write move file"),
            Way::Import => ("Review the import", "Import conversation"),
        };
        let done = review.read.get();
        column()
            .gap(px(14.))
            .child(
                ui::said("move-review", Role::Group, title)
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(heading(title))
                    .child(hint(
                        "Review the messages and files through the end. Press Escape to cancel.",
                    ))
                    .child(text("move-review-text", &review.blocks, cx))
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, _| {
                                if window.content_mask().bounds.contains(&bounds.origin)
                                    && !read.replace(true)
                                {
                                    window.request_animation_frame();
                                }
                            },
                        )
                        .w_full()
                        .h(px(1.)),
                    ),
            )
            .child(
                row()
                    .justify_end()
                    .gap(px(8.))
                    .when(!done, |d| d.child(hint(READ_MORE).flex_1().min_w_0()))
                    .child(button("move-cancel", "Cancel").acts_on(serial).on_click(
                        cx.listener(|s, serial: &Serial, _, cx| s.cancel_move(serial.0, cx)),
                    ))
                    .child(
                        button("move-confirm", confirm)
                            .main()
                            .when(!done, |b| b.off(READ_MORE))
                            .acts_on(serial)
                            .on_click(cx.listener(|s, serial: &Serial, _, cx| {
                                s.confirm_move(serial.0, cx)
                            })),
                    ),
            )
    }

    fn move_receipt(&self, way: Way, receipt: &Receipt, cx: &mut Context<Self>) -> Div {
        let serial = Serial(self.moves.serial);
        let title = match way {
            Way::Export => "Move file written",
            Way::Import => "Conversation imported",
        };
        let text_copy = receipt.text.clone();
        column().gap(px(14.)).child(
            ui::said("move-receipt", Role::Group, title)
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(heading(title))
                .child(text("move-receipt-text", &blocks(&receipt.text), cx))
                .child(
                    row()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            button("move-copy", "Copy receipt")
                                .acts_on(serial)
                                .on_click(cx.listener(move |_, _: &Serial, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        text_copy.clone(),
                                    ));
                                })),
                        )
                        .when(way == Way::Import && receipt.thread_id.is_some(), |d| {
                            d.child(
                                button("move-open", "Open conversation")
                                    .acts_on(serial)
                                    .on_click(cx.listener(|s, serial: &Serial, w, cx| {
                                        s.open_moved(serial.0, w, cx)
                                    })),
                            )
                        })
                        .child(button("move-done", "Done").main().acts_on(serial).on_click(
                            cx.listener(|s, serial: &Serial, _, cx| s.cancel_move(serial.0, cx)),
                        )),
                ),
        )
    }
}
