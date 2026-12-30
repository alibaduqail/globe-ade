//! Read only the host's saved metadata. A tool call in an unfinished transcript
//! is not proof that the visual was published.
use super::Chat;
use crate::{glyph, press::Press, ui};
use gpui::{prelude::*, *};
use uuid::Uuid;

pub(crate) struct Requested(pub Uuid);
impl EventEmitter<Requested> for Chat {}

pub(crate) struct Latest {
    pub id: String,
    pub title: String,
    pub count: usize,
}

#[derive(Default)]
pub(super) enum Visuals {
    #[default]
    Unseen,
    Loading {
        ticket: Uuid,
        changed: bool,
    },
    Ready(Option<Latest>),
}

impl Chat {
    pub(crate) fn invalidate_visuals(&mut self, cx: &mut Context<Self>) {
        let Some(shown) = &mut self.shown else {
            return;
        };
        match &mut shown.visuals {
            Visuals::Loading { changed, .. } => *changed = true,
            state => *state = Visuals::Unseen,
        }
        cx.notify();
    }

    pub(crate) fn visual_response(
        &mut self,
        request: Uuid,
        latest: Option<Latest>,
        cx: &mut Context<Self>,
    ) {
        let Some(shown) = &mut self.shown else {
            return;
        };
        if let Visuals::Loading { ticket, changed } = shown.visuals
            && ticket == request
        {
            if changed {
                shown.visuals = Visuals::Unseen;
                cx.notify();
            } else {
                self.set_visuals(latest, cx);
            }
        }
    }

    pub(crate) fn set_visuals(&mut self, latest: Option<Latest>, cx: &mut Context<Self>) {
        let Some(shown) = &mut self.shown else {
            return;
        };
        let redraw = latest.is_some() || matches!(shown.visuals, Visuals::Ready(Some(_)));
        shown.visuals = Visuals::Ready(latest);
        if redraw {
            cx.notify();
        }
    }

    pub(super) fn visuals_bar(&mut self, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let state = &mut self.shown.as_mut()?.visuals;
        if matches!(state, Visuals::Unseen) {
            let ticket = Uuid::new_v4();
            *state = Visuals::Loading {
                ticket,
                changed: false,
            };
            cx.emit(Requested(ticket));
        }
        let Visuals::Ready(Some(latest)) = state else {
            return None;
        };
        let count = match latest.count {
            1 => "1 visual".to_owned(),
            n => format!("{n} visuals"),
        };
        Some(
            div()
                .id("chat-visuals")
                .debug_selector(|| "chat-visuals".into())
                .flex()
                .items_center()
                .gap(px(8.))
                .flex_shrink_0()
                .px(px(10.))
                .py(px(5.))
                .rounded(px(8.))
                .bg(ui::RAISED)
                .hover(|style| style.bg(ui::HOVER))
                .cursor_pointer()
                .text_size(ui::pt(13.))
                .text_color(ui::MUTED)
                .child(glyph::PICTURE.draw(px(16.), ui::MUTED))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(ui::TEXT)
                        .child(latest.title.clone()),
                )
                .child(div().flex_shrink_0().child(count))
                .child(glyph::OPEN.draw(px(14.), ui::MUTED))
                .tooltip(ui::Tip::view(format!(
                    "Open saved visuals · {}",
                    latest.title
                )))
                .acts_on((cx.entity_id(), latest.id.clone()))
                .on_click(cx.listener(|chat, _, window, cx| {
                    chat.focus_draft(window, cx);
                    window.dispatch_action(Box::new(crate::shell::OpenRenders), cx);
                })),
        )
    }
}
