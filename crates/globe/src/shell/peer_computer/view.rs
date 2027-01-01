//! A single column at every width. Switching between spaces, threads, a
//! conversation and a review gives each the full width of a narrow window.

use super::{
    Conversation, PeerComputer, Stage,
    actions::{Action, Request, Review, TEXT_LIMIT, invalid_text},
    link::{Command, Seen},
};
use crate::{
    press::Serial,
    ui::{self, button, pt},
};
use globe_core::readable::visible;
use globe_protocol::State;
use gpui::{prelude::*, *};
use gpui_base::SelectableText;
use gpui_component::{FocusTrapElement, input::Textarea};
use std::rc::Rc;

pub(super) fn state(state: &State) -> &'static str {
    match state {
        State::Preparing { .. } => "Preparing",
        State::Running => "Running",
        State::Waiting => "Needs an answer",
        State::Stopping => "Stopping",
        State::Error => "Error",
        State::Failed => "Failed",
        State::Stopped => "Stopped",
        State::Done => "Done",
        State::Draft => "Draft",
        State::New => "New",
    }
}

pub(super) fn column() -> Div {
    div().flex().flex_col().min_w_0().w_full()
}

pub(super) fn row() -> Div {
    div().flex().min_w_0().items_center().gap(px(8.))
}

pub(super) fn small(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(pt(12.))
        .line_height(pt(18.))
        .text_color(ui::MUTED)
        .child(text.into())
}

fn note(text: &'static str) -> Div {
    column()
        .p(px(12.))
        .child(ui::said("peer-notice", Role::Status, text).child(text))
}

impl PeerComputer {
    fn header(&self, cx: &mut Context<Self>) -> Div {
        let back = self.space.is_some().then(|| {
            button("peer-back", "Back")
                .small()
                .quiet()
                .acts_on((
                    self.space.as_ref().map(|id| id.as_str().to_owned()),
                    Serial(self.view as usize),
                ))
                .on_click(cx.listener(|this, _, window, cx| this.back(window, cx)))
        });
        row()
            .w_full()
            .flex_shrink_0()
            .px(px(10.))
            .when(cfg!(target_os = "macos"), |bar| bar.pl(px(84.)))
            .py(px(8.))
            .border_b_1()
            .border_color(ui::BORDER)
            .children(back)
            .child(
                column().flex_1().child(small("Globe Connect")).child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(ui::STRONG)
                        .child(self.name.clone()),
                ),
            )
            .child(
                button("peer-close", "Close")
                    .small()
                    .acts_on(cx.entity_id())
                    .on_click(cx.listener(|this, _, _, cx| this.dismiss(cx))),
            )
    }

    fn directory(&self, cx: &mut Context<Self>) -> Div {
        let space = self.space.as_ref().and_then(|s| self.spaces.get(s));
        let label = space.map_or("Spaces", |s| s.name.as_str());
        let start = self.space.as_ref().filter(|_| space.is_some()).map(|id| {
            button("peer-new-thread", "New thread")
                .small()
                .main()
                .acts_on((cx.entity_id(), id.as_str().to_owned()))
                .on_click(cx.listener(PeerComputer::new_thread))
        });
        let mut panel = column()
            .min_h_0()
            .flex_1()
            .child(
                row()
                    .flex_shrink_0()
                    .p(px(12.))
                    .child(
                        div()
                            .truncate()
                            .flex_1()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label.to_owned()),
                    )
                    .children(start),
            )
            .children(self.started.clone().map(|text| {
                column()
                    .px(px(12.))
                    .child(ui::said("peer-started", Role::Status, &text).child(text))
            }));
        if self.rows.is_empty() {
            return panel.child(note(if space.is_some() {
                "No threads in this space."
            } else {
                "No shared spaces on this computer."
            }));
        }
        let this = cx.entity();
        panel = panel.child(
            list(self.list.clone(), move |index, _, cx| {
                this.update(cx, |peer, cx| {
                    let Some(item) = peer.rows.get(index) else {
                        return Empty.into_any_element();
                    };
                    let button = button(("peer-item", index), item.title.clone())
                        .quiet()
                        .w_full()
                        .h(pt(54.))
                        .justify_start()
                        .name(format!("Open {}. {}", item.title, item.detail))
                        .child(
                            column()
                                .overflow_hidden()
                                .child(div().truncate().child(item.title.clone()))
                                .child(small(item.detail.clone()).truncate()),
                        )
                        .acts_on((cx.entity_id(), item.place.clone()))
                        .on_click(cx.listener(|peer, (_, place), window, cx| {
                            peer.select(place, window, cx)
                        }));
                    div()
                        .debug_selector(move || format!("peer-row-{index}"))
                        .w_full()
                        .px(px(5.))
                        .child(button)
                        .into_any_element()
                })
            })
            .w_full()
            .min_h_0()
            .flex_1(),
        );
        panel
    }

    fn block(&self, index: usize, cx: &mut Context<Self>) -> AnyElement {
        let Some(thread) = &self.thread else {
            return Empty.into_any_element();
        };
        let Some(block) = thread.transcript.as_ref().and_then(|t| t.block(index)) else {
            return Empty.into_any_element();
        };
        let part = index - block.first;
        let focus = self.focus.clone();
        let mut line = column()
            .px(px(12.))
            .py(px(3.))
            .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                focus.focus(window, cx)
            });
        if part == 0 {
            let copy = (!block.text.is_empty()).then(|| {
                button(("peer-copy", index), "Copy")
                    .small()
                    .quiet()
                    .name("Copy original message")
                    .acts_on((thread.seen, Serial(block.serial)))
                    .on_click(cx.listener(move |this, (seen, Serial(serial)), _, cx| {
                        if let Some(t) = this.thread.as_ref().filter(|t| &t.seen == seen)
                            && let Some(block) = t
                                .transcript
                                .as_ref()
                                .and_then(|transcript| transcript.block(index))
                            && block.serial == *serial
                        {
                            cx.write_to_clipboard(ClipboardItem::new_string(block.text.clone()));
                        }
                    }))
            });
            line = line.child(
                row()
                    .mt(px(5.))
                    .child(small(block.label.clone()).truncate().flex_1())
                    .children(copy),
            );
        }
        if part < block.body.len() {
            let text = visible(&block.body.part(part)).into_owned();
            line = line.child(
                column()
                    .text_size(pt(14.))
                    .line_height(pt(21.))
                    .when(block.prompt, |s| s.bg(ui::BUBBLE).rounded(px(9.)).p(px(9.)))
                    .child(SelectableText::new(("peer-text", index), text)),
            );
        }
        line.debug_selector(move || format!("peer-message-{index}"))
            .into_any_element()
    }

    fn conversation(&self, thread: &Conversation, cx: &mut Context<Self>) -> Div {
        let title = self
            .threads
            .get(&thread.id)
            .map_or_else(String::new, |t| super::title(&t.title, "Untitled thread"));
        let mut body = column().min_h_0().flex_1().child(
            row()
                .px(px(12.))
                .py(px(7.))
                .flex_shrink_0()
                .child(
                    div()
                        .truncate()
                        .flex_1()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .children(
                    thread
                        .controls
                        .as_ref()
                        .map(|s| small(state(&s.state)).truncate()),
                ),
        );
        if let Some(review) = &thread.review {
            return body.child(thread.review_view(review, cx));
        }
        let Some(transcript) = &thread.transcript else {
            return body.child(note(thread.notice.unwrap_or("Loading conversation…")));
        };
        if thread.earlier || (thread.changes && thread.controls.is_some()) {
            let files = (thread.changes && thread.controls.is_some()).then(|| {
                button("peer-changes", "Changes")
                    .quiet()
                    .small()
                    .when(thread.pending.is_some(), |b| {
                        b.off("Wait for the current request.")
                    })
                    .acts_on(thread.seen)
                    .on_click(cx.listener(PeerComputer::show_changes))
            });
            body = body.child(
                row()
                    .justify_center()
                    .flex_wrap()
                    .flex_shrink_0()
                    .children(files)
                    .children(thread.earlier.then(|| {
                        button(
                            "peer-earlier",
                            if thread.loading {
                                "Loading…"
                            } else {
                                "Earlier messages"
                            },
                        )
                        .small()
                        .quiet()
                        .when(thread.loading || thread.pending.is_some(), |b| {
                            b.off("Wait for the current request.")
                        })
                        .acts_on(thread.seen)
                        .on_click(cx.listener(
                            |peer, seen: &Seen, _, cx| {
                                if let Some(t) = &mut peer.thread
                                    && &t.seen == seen
                                    && !t.loading
                                    && t.earlier
                                    && t.pending.is_none()
                                {
                                    t.loading = true;
                                    t.notice = None;
                                    peer.command(Command::Earlier(seen.view), cx);
                                    cx.notify();
                                }
                            },
                        ))
                    })),
            );
        }
        let this = cx.entity();
        body.child(
            list(transcript.list.clone(), move |index, _, cx| {
                this.update(cx, |peer, cx| peer.block(index, cx))
            })
            .w_full()
            .min_h_0()
            .flex_1()
            .pb(px(8.)),
        )
        .child(thread.composer(cx))
    }
}

impl Conversation {
    fn composer(&self, cx: &mut Context<PeerComputer>) -> Stateful<Div> {
        let mut panel = column()
            .id("peer-composer")
            .debug_selector(|| "peer-composer".into())
            .max_h(relative(0.5))
            .overflow_y_scroll()
            .flex_shrink_0()
            .gap(px(6.))
            .p(px(10.))
            .bg(ui::RAISED)
            .border_t_1()
            .border_color(ui::BORDER)
            .children(
                self.notice
                    .map(|message| small(message).text_color(ui::WARNING)),
            );
        let Some(controls) = &self.controls else {
            return panel.child(small("Waiting for current settings…"));
        };
        let mut actions = row().flex_wrap();
        if let Some(turn) = self.stop_target() {
            actions = actions.child(
                button("peer-stop", "Stop")
                    .small()
                    .danger()
                    .when(self.pending.is_some(), |b| {
                        b.off("Waiting for the other computer.")
                    })
                    .acts_on((self.seen, Action::Stop(turn.clone())))
                    .on_click(cx.listener(PeerComputer::act)),
            );
        }
        if let Some(request) = &controls.request {
            let why = match request {
                Request::Elsewhere(message) => Some(*message),
                Request::Permission { id, .. } if self.answered.as_ref() == Some(id) => {
                    Some("Waiting for the agent.")
                }
                Request::Permission { .. } => controls.access(true).err(),
            };
            if let Some(why) = why {
                panel = panel.child(small(why).text_color(ui::WARNING));
            } else {
                actions = actions.child(
                    button("peer-review", "Review request")
                        .small()
                        .main()
                        .when(self.pending.is_some(), |b| {
                            b.off("Waiting for the other computer.")
                        })
                        .acts_on(self.seen)
                        .on_click(cx.listener(|peer, seen, window, cx| {
                            if let Some(t) = &mut peer.thread
                                && &t.seen == seen
                                && t.pending.is_none()
                            {
                                t.review = Some(Review::Permission {
                                    since: Rc::default(),
                                    repeated: Rc::default(),
                                });
                                t.notice = None;
                                window.focus(&peer.focus, cx);
                                cx.notify();
                            }
                        })),
                );
            }
        }
        if controls.queued > 0 {
            panel = panel.child(small(format!("{} queued", controls.queued)));
        }
        if self.pending.is_some() {
            actions = actions.child(small("Waiting for confirmation…"));
        }
        if controls.request.is_none() {
            let why = controls.access(false).err();
            if let Some(reason) = why {
                panel = panel.child(small(reason).text_color(ui::WARNING));
            } else {
                let view = cx.weak_entity();
                let seen = self.seen;
                panel = panel.child(
                    Textarea::new(&self.draft)
                        .aria_label("Message the agent on the other computer")
                        .on_paste(move |item, _, cx| {
                            let why = if item
                                .entries()
                                .iter()
                                .any(|e| matches!(e, ClipboardEntry::ExternalPaths(_)))
                            {
                                "Paste text only. Files stay on this computer."
                            } else if item.text().as_deref().is_some_and(invalid_text) {
                                TEXT_LIMIT
                            } else {
                                return false;
                            };
                            let _ = view.update(cx, |peer, cx| {
                                if let Some(t) = &mut peer.thread
                                    && t.seen == seen
                                {
                                    t.notice = Some(why);
                                    cx.notify();
                                }
                            });
                            true
                        })
                        .w_full()
                        .bordered(false)
                        .appearance(false),
                );
                let text = self.draft.read(cx).value();
                if invalid_text(&text) {
                    panel = panel.child(small(TEXT_LIMIT).text_color(ui::WARNING));
                }
                actions = actions.child(
                    button("peer-send", "Review & send")
                        .small()
                        .main()
                        .when_some(self.send_reason(cx), ui::Button::off)
                        .acts_on((self.seen, text))
                        .on_click(cx.listener(
                            |peer, (seen, text): &(Seen, SharedString), window, cx| {
                                if let Some(t) = &mut peer.thread
                                    && &t.seen == seen
                                    && t.draft.read(cx).value() == *text
                                    && t.send_reason(cx).is_none()
                                {
                                    t.review = Some(Review::Send(text.clone()));
                                    t.notice = None;
                                    window.focus(&peer.focus, cx);
                                    cx.notify();
                                }
                            },
                        )),
                );
            }
        }
        panel
            .child(actions)
            .child(small(controls.label()).truncate())
            .children(controls.error.as_ref().map(|message| {
                small(format!("Remote error · {}", visible(message))).text_color(ui::WARNING)
            }))
    }

    fn review_view(&self, review: &Review, cx: &mut Context<PeerComputer>) -> Stateful<Div> {
        let mut panel = column()
            .id("peer-review-panel")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .p(px(14.))
            .gap(px(10.));
        let mut buttons =
            row()
                .flex_wrap()
                .child(
                    button("peer-cancel", "Cancel")
                        .acts_on(self.seen)
                        .on_click(cx.listener(|peer, seen, window, cx| {
                            if peer
                                .thread
                                .as_ref()
                                .is_some_and(|t| &t.seen == seen && t.review.is_some())
                            {
                                peer.back(window, cx);
                            }
                        })),
                );
        match review {
            Review::Changes(browser) => {
                return column()
                    .id("peer-change-view")
                    .flex_1()
                    .min_h_0()
                    .child(browser.view(cx));
            }
            Review::Discard => {
                panel = panel.child("Discard your unsent follow-up?");
                buttons = buttons.child(
                    button("peer-discard", "Discard draft")
                        .danger()
                        .acts_on((self.seen, self.draft.read(cx).value()))
                        .on_click(cx.listener(
                            |peer, (seen, text): &(Seen, SharedString), window, cx| {
                                if let Some(t) = &peer.thread
                                    && &t.seen == seen
                                    && t.draft.read(cx).value() == *text
                                    && matches!(t.review, Some(Review::Discard))
                                {
                                    peer.leave_thread(cx);
                                    peer.browse(cx);
                                    window.focus(&peer.focus, cx);
                                    cx.notify();
                                }
                            },
                        )),
                );
            }
            Review::Send(text) => {
                let Some(controls) = &self.controls else {
                    return panel.child("Waiting for current settings…");
                };
                let label = if matches!(controls.state, State::Running) {
                    "Queue"
                } else {
                    "Send"
                };
                panel = panel
                    .child("Send this follow-up on the other computer?")
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(controls.label()),
                    )
                    .child(
                        small(
                            controls
                                .access(false)
                                .unwrap_or("Check permissions on the other computer."),
                        )
                        .text_color(ui::WARNING),
                    )
                    .child(
                        Textarea::new(&self.draft)
                            .w_full()
                            .readonly(true)
                            .aria_label("Follow-up to send"),
                    );
                buttons = buttons.child(
                    button("peer-confirm", label)
                        .main()
                        .when_some(self.send_reason(cx), ui::Button::off)
                        .acts_on((self.seen, Action::Send(text.clone())))
                        .on_click(cx.listener(PeerComputer::act)),
                );
            }
            Review::Permission { since, repeated } => {
                let Some(controls) = &self.controls else {
                    return panel.child("Request withdrawn.");
                };
                let Some(Request::Permission { id, text }) = &controls.request else {
                    return panel.child("Request withdrawn.");
                };
                let since = since.clone();
                let repeated = repeated.clone();
                let watch = canvas(
                    |_, _, _| (),
                    move |bounds, _, window, cx| {
                        let shown = bounds.intersect(&window.content_mask().bounds).size;
                        let all = shown.width + px(1.) >= bounds.size.width
                            && shown.height + px(1.) >= bounds.size.height
                            && window.is_window_active();
                        since.set(all.then(|| {
                            since
                                .get()
                                .unwrap_or_else(|| cx.background_executor().now())
                        }));
                    },
                );
                let card = column()
                    .relative()
                    .flex_shrink_0()
                    .gap(px(8.))
                    .child("Allow this action on the other computer?")
                    .child(small(controls.label()))
                    .child(
                        div()
                            .font_family(ui::code(cx))
                            .text_size(pt(13.))
                            .line_height(pt(19.))
                            .child(SelectableText::new("peer-request-input", text.clone())),
                    )
                    .child(watch.absolute().inset_0());
                panel = panel.capture_any_mouse_down(move |event, _, _| repeated.set(event.click_count > 1))
                    .child(card)
                    .child(small("Keep the whole request in view before answering. If it won’t fit, review it on the other computer."));
                buttons = buttons
                    .child(
                        button("peer-deny", "Deny")
                            .danger()
                            .acts_on((self.seen, Action::Answer(id.clone(), false)))
                            .on_click(cx.listener(PeerComputer::act)),
                    )
                    .child(
                        button("peer-allow", "Allow once")
                            .acts_on((self.seen, Action::Answer(id.clone(), true)))
                            .on_click(cx.listener(PeerComputer::act)),
                    );
            }
        }
        panel
            .child(buttons)
            .children(self.notice.map(|text| small(text).text_color(ui::WARNING)))
    }
}

impl Render for PeerComputer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.stage {
            Stage::Connecting => note("Connecting…"),
            Stage::Listing => note("Loading spaces…"),
            Stage::Online => match (&self.thread, &self.launch) {
                (Some(t), _) => self.conversation(t, cx),
                (None, Some(launch)) => self.launcher(launch, cx),
                (None, None) => self.directory(cx),
            },
            Stage::Offline(message) => {
                note(message)
                    .gap(px(10.))
                    .children(self.recovery.as_ref().map(|_| {
                        button("peer-copy-draft", "Copy draft")
                            .acts_on(cx.entity_id())
                            .on_click(cx.listener(|peer, _, _, cx| {
                                if let Some(text) = &peer.recovery {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        text.to_string(),
                                    ));
                                }
                            }))
                    }))
            }
            Stage::Closed => return Empty.into_any_element(),
        };
        column()
            .id("peer-computer")
            .debug_selector(|| "peer-computer".into())
            .size_full()
            .min_h_0()
            .role(Role::Dialog)
            .aria_label("Remote computer")
            .occlude()
            .overflow_hidden()
            .font_family(ui::text_font(cx))
            .text_color(ui::TEXT)
            .text_size(pt(14.))
            .bg(ui::CARD)
            .track_focus(&self.focus)
            .key_context("PeerComputer")
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                // GPUI dispatches character input only after key propagation.
                // The shell keeps local shortcuts outside this focus path.
                if event.is_held
                    && matches!(event.keystroke.key.as_str(), "enter" | "space")
                    && this
                        .thread
                        .as_ref()
                        .is_some_and(|t| matches!(t.review, Some(Review::Permission { .. })))
                {
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key != "escape" || event.keystroke.modifiers.modified() {
                    return;
                }
                cx.stop_propagation();
                if !event.is_held {
                    if this.thread.as_ref().is_some_and(|t| t.review.is_some())
                        || this.launch.is_some()
                    {
                        this.back(window, cx);
                    } else {
                        this.dismiss(cx);
                    }
                }
            }))
            .items_center()
            .child(self.header(cx))
            .child(body.max_w(pt(880.)))
            .focus_trap("peer-computer", &self.focus)
            .into_any_element()
    }
}
