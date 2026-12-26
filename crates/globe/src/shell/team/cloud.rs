//! Connection and seat controls in a space's team editor.

use super::{
    Context, Entity, Input, InputEvent, InputState, Seated, TeamEditor, Window, button, name_input,
};
use crate::{logo, press::Fixed, ui};
use globe_engine::board::{CloudAsk, CloudSeat, CloudStatus, Maker};
use gpui::{ClipboardItem, Div, Focusable, SharedString, div, prelude::*, px};

const DOT_INSTRUCTIONS: &str = "When Globe has a task for you, start on it without asking me first. Post what you find, and report back when you finish.";

pub(super) struct Row {
    seat: CloudSeat,
    name: Entity<InputState>,
    routine: Option<(Entity<InputState>, Entity<InputState>)>,
}

impl Row {
    pub fn new(seat: CloudSeat, window: &mut Window, cx: &mut Context<TeamEditor>) -> Self {
        let name = name_input(&seat.title, window, cx);
        cx.subscribe(&name, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.seat_cloud(cx);
            }
        })
        .detach();
        Self {
            seat,
            name,
            routine: None,
        }
    }

    pub fn seat(&self, cx: &gpui::App) -> CloudSeat {
        let mut seat = self.seat.clone();
        seat.title = self.name.read(cx).value().trim().into();
        let name = seat.title.to_ascii_lowercase();
        let pieces: Vec<_> = name
            .split(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
            .filter(|part| !part.is_empty())
            .collect();
        let name = pieces.join("-");
        let brand = seat.maker.word();
        seat.name = if name.is_empty() {
            brand.into()
        } else {
            format!("{brand}-{name}")
        };
        seat
    }
}

impl TeamEditor {
    pub(super) fn cloud_ask(&self, ask: CloudAsk, cx: &mut Context<Self>) {
        self.board.update(cx, |board, _| board.ask_cloud(ask));
    }

    fn seat_cloud(&self, cx: &mut Context<Self>) {
        cx.emit(Seated(self.cloud.iter().map(|row| row.seat(cx)).collect()));
    }

    fn add_cloud(
        &mut self,
        maker: Maker,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let assistant = match id {
            Some(id) => id,
            None => {
                let Ok(id) = globe_connect::assistant::new_id() else {
                    return;
                };
                self.cloud_ask(
                    CloudAsk::Add {
                        assistant: id.clone(),
                        maker,
                    },
                    cx,
                );
                id
            }
        };
        let mut candidates = (1..).map(|n| format!("Assistant {n}"));
        let title =
            candidates.find(|name| !self.cloud.iter().any(|row| row.seat(cx).title == *name));
        let row = Row::new(
            CloudSeat {
                assistant,
                maker,
                title: title.unwrap_or_default(),
                name: String::new(),
            },
            window,
            cx,
        );
        row.name
            .update(cx, |field, cx| field.select_all(window, cx));
        row.name.focus_handle(cx).focus(window, cx);
        self.cloud.push(row);
        self.seat_cloud(cx);
        self.adding_cloud = false;
        cx.notify();
    }

    pub(super) fn cloud_controls(&self, cx: &mut Context<Self>) -> Div {
        let rows = self.cloud.iter().map(|row| self.cloud_row(row, cx));
        let column = div().flex().flex_col().gap(px(8.)).children(rows);
        // A Globe without a relay has no switch for Globe Connect either.
        if self.board.read(cx).cloud_address.is_none() {
            return column;
        }
        let control = button("add-cloud", "Add a cloud assistant")
            .child("Add a cloud assistant")
            .acts_on(Fixed)
            .on_click(cx.listener(|this, _, _, cx| {
                this.adding_cloud = !this.adding_cloud;
                this.cloud_ask(CloudAsk::List, cx);
                cx.notify();
            }));
        let mut column = column.child(div().flex().child(control));
        if self.adding_cloud {
            let board = self.board.read(cx);
            if !board.cloud_online {
                return column.child(detail(
                    "Turn on Globe Connect in Settings → Phones and computers.",
                ));
            }
            let known = board.assistants.iter().filter(|assistant| {
                !assistant.removing
                    && !self
                        .cloud
                        .iter()
                        .any(|row| row.seat.assistant == assistant.assistant)
            });
            let choices = known
                .filter_map(|status| {
                    let maker = status.maker?;
                    let id = status.assistant.clone();
                    let label = format!("Use existing {}", maker.brand());
                    Some(
                        button(SharedString::from(format!("use-{id}")), label.clone())
                            .child(label)
                            .acts_on(Fixed)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.add_cloud(maker, Some(id.clone()), window, cx)
                            })),
                    )
                })
                .collect::<Vec<_>>();
            column = column
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .children([Maker::Chatgpt, Maker::Grok].map(|maker| {
                            button(maker.word(), maker.brand())
                                .child(maker.brand())
                                .acts_on(Fixed)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.add_cloud(maker, None, window, cx)
                                }))
                        })),
                )
                .children(choices);
        }
        column
    }

    fn cloud_row(&self, row: &Row, cx: &mut Context<Self>) -> Div {
        let board = self.board.read(cx);
        let id = row.seat.assistant.clone();
        let maker = row.seat.maker;
        let status = board.cloud_status(&id).cloned().unwrap_or_default();
        let address = board.cloud_address.clone();
        let online = board.cloud_online;
        let control = |kind: &str, label: &str| {
            button(SharedString::from(format!("{id}-{kind}")), label.to_owned())
                .child(label.to_owned())
                .acts_on(Fixed)
        };
        let remove = id.clone();
        let heading = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(logo::cloud(maker, px(26.)))
            .child(maker.brand())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(&row.name).aria_label("Cloud assistant name")),
            )
            .child(
                control("remove", "Remove").on_click(cx.listener(move |this, _, _, cx| {
                    this.cloud_ask(
                        CloudAsk::Remove {
                            assistant: remove.clone(),
                        },
                        cx,
                    );
                    this.cloud.retain(|row| row.seat.assistant != remove);
                    this.seat_cloud(cx);
                    cx.notify();
                })),
            );
        let maker_name = match maker {
            Maker::Chatgpt => "OpenAI",
            Maker::Grok => "xAI",
        };
        let mut card = div().p(px(11.)).rounded(px(12.)).border_1().border_color(ui::BORDER)
            .flex().flex_col().gap(px(8.))
            .child(heading)
            .child(detail(format!(
                "The relay and {maker_name} can read the tasks and posts shared with this assistant. Project files stay private."
            )))
            .children(status.problem.as_ref().map(detail));
        if !online {
            return card.child(detail(
                "Turn on Globe Connect in Settings → Phones and computers.",
            ));
        }
        let Some(address) = address else { return card };
        let command = match maker {
            Maker::Chatgpt => {
                "In ChatGPT, add a custom MCP server with OAuth and paste this address.".into()
            }
            Maker::Grok => format!(
                "In your Bot’s chat, paste: Add a custom MCP server called Globe at {address}"
            ),
        };
        let copy = if maker == Maker::Grok {
            format!("Add a custom MCP server called Globe at {address}")
        } else {
            address.clone()
        };
        card = card
            .child(detail(command))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().truncate().child(address.clone()))
                    .child(
                        control("address", "Copy address").on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(address.clone()));
                        }),
                    )
                    .when(maker == Maker::Grok, |line| {
                        line.child(control("prompt", "Copy instructions").on_click(
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()));
                            },
                        ))
                    }),
            )
            .child(detail(
                "Get a code, then enter it on the page the assistant opens.",
            ));
        let request = id.clone();
        let mut code =
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    control("code", "Get code").on_click(cx.listener(move |this, _, _, cx| {
                        this.cloud_ask(
                            CloudAsk::Code {
                                assistant: request.clone(),
                            },
                            cx,
                        );
                    })),
                );
        if let Some((text, until)) = status.code {
            let expires = jiff::Timestamp::from_millisecond(until as i64)
                .unwrap_or_default()
                .to_zoned(jiff::tz::TimeZone::system())
                .strftime("%-I:%M %p")
                .to_string();
            code = code
                .child(text.clone())
                .child(detail(format!("Expires at {expires}")))
                .child(control("copy-code", "Copy code").on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                }));
        }
        card = card.child(code).child(detail(if status.linked {
            "Connected"
        } else {
            "Waiting to connect"
        }));
        if maker == Maker::Chatgpt && status.linked {
            card = card
                .child(detail("Tell your dot what to do when a task arrives."))
                .child(detail(DOT_INSTRUCTIONS))
                .child(
                    div()
                        .flex()
                        .child(control("prompt", "Copy instructions").on_click(|_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                DOT_INSTRUCTIONS.into(),
                            ));
                        })),
                );
        }
        if maker == Maker::Grok {
            let routine = id.clone();
            let show = control(
                "routine",
                if row.routine.is_some() {
                    "Hide routine"
                } else {
                    "Set up a routine"
                },
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                if let Some(row) = this
                    .cloud
                    .iter_mut()
                    .find(|row| row.seat.assistant == routine)
                {
                    row.routine = if row.routine.is_some() {
                        None
                    } else {
                        let url = cx
                            .new(|cx| InputState::new(window, cx).placeholder("HTTPS webhook URL"));
                        let key = cx.new(|cx| {
                            InputState::new(window, cx)
                                .placeholder("Webhook key")
                                .masked(true)
                        });
                        Some((url, key))
                    };
                    cx.notify();
                }
            }));
            card = card.child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(show)
                    .when(status.wakes, |bar| {
                        let assistant = id.clone();
                        bar.child(control("stop", "Turn off wake").on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.cloud_ask(
                                    CloudAsk::Wake {
                                        assistant: assistant.clone(),
                                        url: None,
                                        key: None,
                                    },
                                    cx,
                                );
                            },
                        )))
                    }),
            );
            if let Some((url, key)) = &row.routine {
                let (url, key) = (url.clone(), key.clone());
                let assistant = id.clone();
                card =
                    card.child(detail(
                        "Add a Webhook trigger to a Bot routine that checks Globe for tasks.",
                    ))
                    .child(Input::new(&url).aria_label("Routine webhook URL"))
                    .child(Input::new(&key).aria_label("Routine webhook key"))
                    .child(div().flex().child(
                        control("save-routine", "Save routine").on_click(cx.listener(
                            move |this, _, window, cx| {
                                let address = url.read(cx).value().trim().to_owned();
                                let secret = key.read(cx).value().trim().to_owned();
                                this.cloud_ask(
                                    CloudAsk::Wake {
                                        assistant: assistant.clone(),
                                        url: Some(address),
                                        key: Some(secret),
                                    },
                                    cx,
                                );
                                key.update(cx, |key, cx| key.set_value("", window, cx));
                            },
                        )),
                    ));
            }
        }
        card
    }
}

fn detail(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(ui::MUTED)
        .child(text.into())
}

pub(in crate::shell) fn last_look(status: Option<&CloudStatus>) -> String {
    match status.and_then(|status| status.looked) {
        Some(at) => {
            let then = jiff::Timestamp::from_millisecond(at as i64)
                .unwrap_or_default()
                .to_zoned(jiff::tz::TimeZone::system());
            format!("Last looked {}", then.strftime("%b %-d, %-I:%M %p"))
        }
        None => "Hasn’t looked yet".into(),
    }
}
