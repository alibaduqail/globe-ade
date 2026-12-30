use super::{Action, Chat, Message, Thread, again::Reply};
use crate::{
    history::Visibility,
    press::{Fixed, Serial},
    ui::{self, button},
};
use globe_core::session::{BlockId, BlockState, ItemContent, Outcome, Turn, TurnState};
use gpui::{prelude::*, *};
use gpui_component::menu::{PopupMenu, PopupMenuItem};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum OpenTarget {
    #[default]
    Panel,
    Main,
}

pub(crate) enum SideChat {
    Start {
        draft: Message,
        command: Option<Message>,
    },
    Open {
        id: String,
        main: bool,
    },
    Main,
    Back,
    Add(String),
    Close(Option<Message>),
}

impl EventEmitter<SideChat> for Chat {}

impl Chat {
    pub(crate) fn side_chat_window(&self) -> Option<AnyWindowHandle> {
        self.shown.as_ref().map(|shown| shown.window)
    }

    pub(crate) fn side_chat_placement(&mut self, panel: bool, cx: &mut Context<Self>) {
        if self.details.companion != panel {
            self.details.companion = panel;
            cx.notify();
        }
    }

    pub(crate) fn side_panel_available(&self) -> bool {
        !self.detached && self.thread.read(Thread::open)
    }

    pub(crate) fn is_side_chat(&self) -> bool {
        self.thread
            .read(|t| t.record().side_chat_parent().is_some())
    }

    pub(crate) fn side_context_id(&self) -> Option<String> {
        self.thread.read(|t| {
            t.record()
                .side_context()
                .map(|source| source.thread.clone())
        })
    }

    pub(crate) fn can_start_side_chat(&self) -> bool {
        !self.branching && self.thread.read(|t| t.can_start_side_chat().is_ok())
    }

    fn side_chat_consent_hint(&self) -> Option<&'static str> {
        self.thread.read(|thread| {
            let record = thread.record();
            if thread.shares_history()
                || !thread.open()
                || !record.opened()
                || record.unsent()
                || record.side_chat_parent().is_some()
                || record.delegation().is_some()
                || record.board_agent().is_some()
            {
                return None;
            }
            Some(if thread.at_work() {
                "When the reply finishes, turn on “Share history with providers and tools” above the composer."
            } else if record.sources.is_empty() {
                "Finish a new message in this chat to make history sharing available."
            } else {
                "To start a side chat, turn on “Share history with providers and tools” above the composer."
            })
        })
    }

    pub(crate) fn new_side_chat(&self, cx: &mut Context<Self>) {
        if self.can_start_side_chat() {
            cx.emit(SideChat::Start {
                draft: Message::default(),
                command: None,
            });
        }
    }

    pub(super) fn side_command(&mut self, question: &str, cx: &mut Context<Self>) {
        let refusal = if self.branching {
            Some("Wait for the new thread to open.")
        } else if self.rewriting.is_some() {
            Some("Finish editing the queued message before starting a side chat.")
        } else {
            self.side_chat_consent_hint().or_else(|| {
                self.thread
                    .read(|thread| thread.can_start_side_chat().err())
            })
        };
        if let Some(why) = refusal {
            let _ = self.thread.desk(Action::Report(why.into()));
            cx.notify();
            return;
        }
        if self.waits_for_pictures(Action::Submit, cx) {
            return;
        }
        let command = self.draft_message(cx);
        let draft = Message {
            text: question.to_owned(),
            pictures: command.pictures.clone(),
        };
        cx.emit(SideChat::Start {
            draft,
            command: Some(command),
        });
    }

    pub(crate) fn take_side_command(
        &mut self,
        command: &Message,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.draft_message(cx) != *command {
            return false;
        }
        self.pictures.leave();
        self.clear_draft(window, cx);
        self.save(cx);
        for picture in &command.pictures {
            let _ = self.thread.desk(Action::Discard(picture.clone()));
        }
        true
    }

    pub(crate) fn send_side_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_side_chat() && !self.draft_message(cx).is_blank() {
            let _ = self.send_draft(window, cx, Action::Submit);
            cx.notify();
        }
    }

    pub(crate) fn add_side_reply(
        &mut self,
        reply: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_conversation();
        self.cite(reply, window, cx);
    }

    pub(super) fn side_chat_details(&self, cx: &Context<Self>) -> Option<Div> {
        if self.is_side_chat() {
            return None;
        }
        let can_start = self.can_start_side_chat();
        let hint = self.side_chat_consent_hint();
        let entries = self.side_entries();
        if !can_start && hint.is_none() && entries.is_empty() {
            return None;
        }
        let mut section = div()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .mt(px(6.))
            .pt(px(6.))
            .border_t_1()
            .border_color(ui::BORDER)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .pl(px(9.))
                    .child(
                        div()
                            .text_size(ui::pt(12.))
                            .text_color(ui::MUTED)
                            .child("Side chats"),
                    )
                    .when(can_start, |s| {
                        s.child(
                            button("new-side-chat", "New side chat")
                                .small()
                                .quiet()
                                .acts_on(Fixed)
                                .on_click(cx.listener(|chat, _, _, cx| chat.new_side_chat(cx))),
                        )
                    }),
            )
            .when_some(hint, |section, hint| {
                section.child(
                    ui::said("side-chat-consent", Role::Status, hint)
                        .debug_selector(|| "side-chat-consent".into())
                        .px(px(9.))
                        .py(px(5.))
                        .text_size(ui::pt(12.))
                        .text_color(ui::MUTED)
                        .child(hint),
                )
            });
        for (index, entry) in entries.into_iter().enumerate() {
            let label = entry.name;
            let id = entry.id.clone();
            section = section.child(
                div()
                    .id(("side-chat-row", index))
                    .debug_selector(move || format!("side-chat-row-{index}"))
                    .on_mouse_down(
                        MouseButton::Middle,
                        cx.listener(move |_, _, _, cx| {
                            cx.stop_propagation();
                            cx.emit(SideChat::Open {
                                id: id.clone(),
                                main: true,
                            });
                        }),
                    )
                    .child(
                        button(("side-chat", index), label.clone())
                            .quiet()
                            .w_full()
                            .justify_start()
                            .gap(px(6.))
                            .px(px(9.))
                            .tip(format!("{label} · Command-click to open in the main view"))
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .when_some(entry.status, |s, status| {
                                s.child(
                                    div().text_size(px(11.)).text_color(ui::MUTED).child(status),
                                )
                            })
                            .acts_on(entry.id)
                            .on_click(cx.listener(|_, id: &String, window, cx| {
                                cx.emit(SideChat::Open {
                                    id: id.clone(),
                                    main: window.modifiers().secondary(cx),
                                })
                            })),
                    ),
            );
        }
        Some(section)
    }

    pub(super) fn side_entries(&self) -> Vec<Entry> {
        let mut entries = self
            .thread
            .side_chats()
            .into_iter()
            .filter_map(|child| {
                child.read(|t| {
                    let summary = t.summary();
                    if summary.visibility == Visibility::Archived {
                        return None;
                    }
                    let status = if summary.needs_attention {
                        Some("Waiting")
                    } else if summary.at_work {
                        Some("Working")
                    } else if summary.unread {
                        Some("Unread")
                    } else if summary.unsent {
                        Some("Draft")
                    } else {
                        None
                    };
                    Some(Entry {
                        id: child.id().to_owned(),
                        name: summary.title.into_owned(),
                        updated: summary.used_ms,
                        has_turns: !t.record().unsent(),
                        status,
                    })
                })
            })
            .collect::<Vec<_>>();
        entries.sort_unstable_by(|a, b| b.updated.cmp(&a.updated).then(a.id.cmp(&b.id)));
        entries
    }

    pub(super) fn side_chat_bar(&self, cx: &Context<Self>) -> Option<Div> {
        let side = self.is_side_chat();
        let controls = side || self.details.companion;
        let origin = self.side_context_id();
        if !controls && origin.is_none() {
            return None;
        }
        let source = match origin {
            Some(id) => self
                .thread
                .engine()
                .thread(&id)
                .map(|parent| parent.read(|thread| thread.record().heading().into_owned())),
            None => self.begun_from(),
        }
        .unwrap_or_else(|| "main thread".into());
        let back = format!("Context from {source}");
        let (latest, unused) = self.thread.read(|t| {
            (
                side.then(|| t.last_completed_reply()).flatten(),
                side && t.record().unsent() && !t.at_work() && t.queue().is_empty(),
            )
        });
        Some(
            div()
                .debug_selector(|| "side-chat-bar".into())
                .flex()
                .flex_wrap()
                .items_center()
                .flex_shrink_0()
                .px(px(8.))
                .py(px(5.))
                .gap(px(4.))
                .border_b_1()
                .border_color(ui::BORDER)
                .child(
                    button("side-parent", back.clone())
                        .small()
                        .quiet()
                        .min_w(px(110.))
                        .flex_1()
                        .justify_start()
                        .tip(back.clone())
                        .child(div().truncate().child(back))
                        .acts_on(Fixed)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(SideChat::Back))),
                )
                .when_some(latest, |bar, turn| {
                    bar.child(
                        button("side-add", "Add to chat")
                            .small()
                            .tip("Quote this reply in the parent draft")
                            .acts_on(Serial(turn))
                            .on_click(cx.listener(|chat, turn: &Serial, _, cx| {
                                if let Some(text) = chat.thread.read(|t| reply_at(t, turn.0)) {
                                    cx.emit(SideChat::Add(text));
                                }
                            })),
                    )
                })
                .when(
                    controls && (self.details.companion || self.detached),
                    |bar| {
                        bar.child(
                            button("side-main", "Main view")
                                .small()
                                .quiet()
                                .acts_on(Fixed)
                                .on_click(cx.listener(|_, _, _, cx| cx.emit(SideChat::Main))),
                        )
                    },
                )
                .when(controls, |bar| {
                    bar.child(
                        button("side-close", if unused { "Discard" } else { "Close" })
                            .small()
                            .quiet()
                            .when(unused && self.pictures.adding(), |b| {
                                b.off("Wait for attachments to finish")
                            })
                            .acts_on(if unused { "discard" } else { "close" })
                            .on_click(cx.listener(move |chat, _, _, cx| {
                                let discard = unused.then(|| chat.draft_message(cx));
                                cx.emit(SideChat::Close(discard));
                            })),
                    )
                }),
        )
    }

    pub(super) fn side_reply_menu(
        &self,
        chat: &WeakEntity<Self>,
        block: BlockId,
        selection: Option<String>,
        menu: PopupMenu,
    ) -> PopupMenu {
        let Some(selection) = selection else {
            return menu;
        };
        let child = self.is_side_chat();
        if !self.thread.read(|t| {
            t.record().session.turns().iter().rev().any(|turn| {
                (!child || matches!(turn.state, TurnState::Finished(Outcome::Completed)))
                    && turn.items.iter().any(|item| {
                        item.block == block
                            && matches!(item.content, ItemContent::Text(_))
                            && (!child || item.state == BlockState::Completed)
                    })
            })
        }) {
            return menu;
        }
        if !child && !self.can_start_side_chat() {
            return if self.side_chat_consent_hint().is_some() {
                menu.item(
                    PopupMenuItem::new("Ask in side chat · Enable history sharing").disabled(true),
                )
            } else {
                menu
            };
        }
        let chat = chat.clone();
        if child {
            return menu.item(PopupMenuItem::new("Add selection to chat").on_click(
                move |_, _, cx| {
                    let _ = chat.update(cx, |_, cx| cx.emit(SideChat::Add(selection.clone())));
                },
            ));
        }
        menu.item(
            PopupMenuItem::new("Ask in side chat").on_click(move |_, _, cx| {
                let _ = chat.update(cx, |chat, cx| chat.ask_in_side_chat(&selection, cx));
            }),
        )
    }

    pub(crate) fn ask_in_side_chat(&self, selection: &str, cx: &mut Context<Self>) {
        if !self.can_start_side_chat() || selection.trim().is_empty() {
            return;
        }
        let source = globe_core::readable::visible(selection);
        let quote = format!("> {}\n\n", source.trim().replace('\n', "\n> "));
        if quote.len() > 64 << 10 || quote.lines().count() > 1_000 {
            let _ = self.thread.desk(Action::Report(
                "Select a shorter passage to ask about.".into(),
            ));
            cx.notify();
            return;
        }
        cx.emit(SideChat::Start {
            draft: quote.into(),
            command: None,
        });
    }
}

pub(super) struct Entry {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) has_turns: bool,
    updated: u64,
    status: Option<&'static str>,
}

fn reply_at(thread: &Thread, index: usize) -> Option<String> {
    let turn = thread.record().session.turns().get(index)?;
    completed_reply(turn)
}

fn completed_reply(turn: &Turn) -> Option<String> {
    if !matches!(turn.state, TurnState::Finished(Outcome::Completed)) {
        return None;
    }
    let block = Reply::last_text(turn)?;
    turn.items
        .iter()
        .rev()
        .find_map(|item| match &item.content {
            ItemContent::Text(text)
                if item.block == block && item.state == BlockState::Completed =>
            {
                Some(text.clone())
            }
            _ => None,
        })
}

pub(super) fn mention_quote(
    child: &globe_engine::engine::ThreadHandle,
    owner: &str,
    title: &str,
) -> Result<String, String> {
    let transcript = child
        .read(|thread| {
            let record = thread.record();
            (record.side_chat_parent() == Some(owner) && record.visibility != Visibility::Archived)
                .then(|| thread.transcript())
        })
        .ok_or("This side chat is no longer available.")?;
    let transcript = transcript.read()?;
    let answer = transcript
        .turns()
        .iter()
        .rev()
        .find_map(|turn| completed_reply(turn))
        .ok_or("Wait for a completed reply in that side chat.")?;
    let text = globe_core::readable::visible(&answer);
    let quote = text.trim().replace('\n', "\n> ");
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(format!("“{title}”\n> {quote}\n\n"))
}
