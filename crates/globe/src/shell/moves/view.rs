use super::*;
use crate::{
    press::Serial,
    ui::{self, button},
};
use gpui_component::input::Input;

const EXPORT: &str = "After the reply finishes, enable “Share history with providers and tools” above the composer. Review the messages, unpushed commits and working files before saving. The file is unencrypted.";
const SEND: &str = "Or send it over SSH to the private Globe inbox of another computer, using a host you already trust with key sign-in. Nothing changes there until someone imports it.";
const IMPORT: &str = "Review a file from another computer. Globe creates a separate branch and checkout. No agent starts.";
const RECEIVED: &str = "Conversations sent to this computer with Send over SSH. Compare the fingerprint with the sender’s receipt before you import.";
const ADOPT: &str = "For a project that isn’t on this computer yet. Type the address of its repository and choose a new folder. Globe clones the committed files without saved sign-ins or SSH keys, adds the folder as a project, then shows the import review. A move file never chooses the address.";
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

fn field(name: &'static str, input: &Entity<InputState>) -> Div {
    div()
        .min_w_0()
        .flex_1()
        .flex()
        .flex_col()
        .gap(px(5.))
        .child(div().font_weight(FontWeight::MEDIUM).child(name))
        .child(Input::new(input).aria_label(name).w_full())
}

fn kib(bytes: u64) -> String {
    format!("{} KiB", bytes.div_ceil(1024))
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
                    Way::Send => "Sending over SSH…",
                    Way::Import => "Importing the conversation…",
                    Way::Adopt => "Cloning the repository and adding the project…",
                };
                return column().child(
                    card().child(ui::said("move-status", Role::Status, status).child(status)),
                );
            }
            Step::Done(way, receipt) => return self.move_receipt(*way, receipt, cx),
            Step::Added(adopted) => return self.move_added(adopted, cx),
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
        let off = |b: ui::Button| {
            b.when(busy, |b| b.off("Another move is being checked."))
                .when(!host, |b| b.off(NO_HOST))
        };
        let remote = policy::current().require(Capability::Remote).err();
        let send = button("move-send", "Send over SSH…").when_some(remote, |b, why| b.off(why));
        let send = off(send).acts_on(revision).on_click(cx.listener(
            move |s, revision: &Serial, _, cx| {
                if s.moves.serial == revision.0 {
                    s.review_send(cx);
                }
            },
        ));
        let fields = self.moves.fields.as_ref();
        let export = match &target.chat {
            Some(chat) => card()
                .child(heading("Export this conversation"))
                .child(div().truncate().child(if chat.title.is_empty() {
                    "Untitled conversation".to_owned()
                } else {
                    chat.title.clone()
                }))
                .child(hint(EXPORT))
                .child(row().child(choose("move-export", "Export to file…", Way::Export)))
                .child(hint(SEND))
                .when_some(fields, |d, fields| {
                    d.child(
                        row()
                            .items_end()
                            .child(field("SSH host", &fields.host))
                            .child(field("Port", &fields.port).max_w(px(120.)))
                            .child(send),
                    )
                }),
            None => card()
                .child(heading("Export a conversation"))
                .child(hint("Open the conversation in this project first.")),
        };
        let import = card()
            .child(heading(format!("Import into {}", target.name)))
            .child(hint(ui::path(&target.root)))
            .child(hint(IMPORT))
            .child(row().child(choose("move-import", "Import file…", Way::Import)));
        let received = card()
            .child(heading("Received over SSH"))
            .child(hint(RECEIVED))
            .child(match &self.moves.received {
                Received::Unread => {
                    hint("Globe can’t find its profile, so it can’t read the inbox.")
                }
                Received::Reading { .. } => hint("Reading the inbox…"),
                Received::Failed(error) => hint(error.clone()),
                Received::Listed(arrived) if arrived.is_empty() => hint("Nothing has arrived yet."),
                Received::Listed(arrived) => {
                    let code = ui::code(cx);
                    column().children(arrived.iter().enumerate().map(|(index, package)| {
                        let subject = (revision, package.id.clone());
                        let here = button(("move-received", index), "Review import")
                            .name(format!("Review import of {}", package.id));
                        let adopt = button(("move-received-new", index), "Into a new project…")
                            .name(format!("Import {} into a new project", package.id));
                        row()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(200.))
                                    .font_family(code.clone())
                                    .text_size(px(13.))
                                    .line_height(px(19.))
                                    .whitespace_normal()
                                    .child(format!("{}  {}", package.id, kib(package.bytes))),
                            )
                            .child(off(here).acts_on(subject.clone()).on_click(cx.listener(
                                |s, (revision, id): &(Serial, String), _, cx| {
                                    if s.moves.serial == revision.0 {
                                        s.review_received(id.clone(), cx);
                                    }
                                },
                            )))
                            .child(off(adopt).acts_on(subject).on_click(cx.listener(
                                |s, (revision, id): &(Serial, String), _, cx| {
                                    if s.moves.serial == revision.0 {
                                        s.choose_adoption(Some(id.clone()), cx);
                                    }
                                },
                            )))
                    }))
                }
            });
        let adopt = card()
            .child(heading("Import into a new project"))
            .child(hint(ADOPT))
            .when_some(fields, |d, fields| {
                d.child(field("Repository address", &fields.address))
            })
            .child(
                row().child(
                    off(button("move-adopt", "Import file into a new project…"))
                        .acts_on(revision)
                        .on_click(cx.listener(move |s, revision: &Serial, _, cx| {
                            if s.moves.serial == revision.0 {
                                s.choose_adoption(None, cx);
                            }
                        })),
                ),
            );
        panel
            .when(busy, |d| {
                let status = "Waiting for a file or the local Globe host…";
                d.child(ui::said("move-status", Role::Status, status).child(hint(status)))
            })
            .child(export)
            .child(import)
            .child(received)
            .child(adopt)
    }

    fn move_review(&self, review: &Review, cx: &mut Context<Self>) -> Div {
        let serial = Serial(review.job.serial);
        let read = review.read.clone();
        let (title, confirm) = match review.job.way {
            Way::Export => ("Review the export", "Write move file"),
            Way::Send => ("Review the send", "Send conversation"),
            Way::Import => ("Review the import", "Import conversation"),
            Way::Adopt => ("Review the new project", "Clone and add project"),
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
                            .on_click(cx.listener(|s, serial: &Serial, window, cx| {
                                s.confirm_move(serial.0, window, cx)
                            })),
                    ),
            )
    }

    fn move_receipt(&self, way: Way, receipt: &Receipt, cx: &mut Context<Self>) -> Div {
        let serial = Serial(self.moves.serial);
        let title = match way {
            Way::Export => "Move file written",
            Way::Send => "Received on the other computer",
            Way::Import => "Conversation imported",
            Way::Adopt => "Project added",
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

    fn move_added(&self, adopted: &Adopted, cx: &mut Context<Self>) -> Div {
        let serial = Serial(self.moves.serial);
        let title = "Project added";
        let message = format!(
            "Cloned into {}\n\nReview the import into this project next. Nothing has been imported yet.",
            ui::path(&adopted.root)
        );
        column().gap(px(14.)).child(
            ui::said("move-added", Role::Group, title)
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(heading(title))
                .child(text("move-added-text", &blocks(&message), cx))
                .child(
                    row()
                        .justify_end()
                        .gap(px(8.))
                        .child(button("move-later", "Not now").acts_on(serial).on_click(
                            cx.listener(|s, serial: &Serial, _, cx| s.cancel_move(serial.0, cx)),
                        ))
                        .child(
                            button("move-review-import", "Review import")
                                .main()
                                .acts_on(serial)
                                .on_click(cx.listener(|s, serial: &Serial, window, cx| {
                                    s.review_adopted(serial.0, window, cx)
                                })),
                        ),
                ),
        )
    }
}
