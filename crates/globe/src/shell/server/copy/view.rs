use super::{Serial, Shell, Stage};
use crate::ui::{self, button, pt};
use gpui::{prelude::*, *};

fn note(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_color(ui::MUTED)
        .text_size(pt(13.))
        .line_height(pt(18.))
        .whitespace_normal()
        .child(text.into())
}

impl Shell {
    pub(in crate::shell) fn copy_view(&self, root: Div, cx: &mut Context<Self>) -> Div {
        let Some(review) = &self.servers.copy else {
            return root;
        };
        let revision = Serial(self.servers.copy_revision);
        let mut card = div()
            .id(("copy-panel", revision.0))
            .occlude()
            .w(px(585.))
            .max_w(relative(0.94))
            .max_h(relative(0.9))
            .overflow_y_scroll()
            .rounded(px(16.))
            .bg(ui::CARD)
            .shadow_lg()
            .border_1()
            .border_color(ui::BORDER)
            .text_color(ui::TEXT)
            .text_size(pt(14.))
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(pt(18.))
                    .child("Copy conversation"),
            );
        let mut actions = div().flex().flex_shrink_0().gap(px(8.));
        let mut close = "Close";
        match &review.stage {
            Stage::Reading => card = card.child(note("Preparing the conversation…")),
            Stage::Ready {
                copy, destinations, ..
            } => {
                close = "Cancel";
                card = card.child(note("Only the messages below will go to the chosen project. Check them for private details. Your original stays here. Files, drafts and agent sessions stay behind."));
                if copy.omitted != 0 {
                    card = card.child(
                        note(format!(
                            "Omitted {} turns for privacy, length or missing replies.",
                            copy.omitted
                        ))
                        .text_color(ui::WARNING),
                    );
                }
                let mut transcript = div()
                    .id(("copy-text", revision.0))
                    .h(px(180.))
                    .flex_shrink_0()
                    .overflow_y_scroll()
                    .rounded(px(8.))
                    .p(px(10.))
                    .border_1()
                    .border_color(ui::BORDER);
                for turn in &copy.turns {
                    for (role, text) in [("You", &turn.user), ("Assistant", &turn.assistant)] {
                        transcript = transcript
                            .child(note(role).font_weight(FontWeight::SEMIBOLD))
                            .child(div().whitespace_normal().mb(px(8.)).child(text.clone()));
                    }
                }
                card = card.child(transcript);
                for (index, target) in destinations.iter().enumerate() {
                    let id = if index == 0 {
                        ElementId::from("copy-confirm")
                    } else {
                        ("copy-confirm", index).into()
                    };
                    card = card.child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .gap(px(12.))
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(target.label.clone())
                                    .child(note(target.root.clone()))
                                    .child(note(target.environment.clone())),
                            )
                            .child(
                                button(id, "Copy here")
                                    .main()
                                    .acts_on((revision, Serial(index)))
                                    .on_click(cx.listener(Self::send_copy)),
                            ),
                    );
                }
            }
            Stage::Waiting => card = card.child(note("Saving your copy…")),
            Stage::Saved(target, _) => {
                card = card.child(note(format!(
                    "Saved to {}. Your original stays here. No agent was started.",
                    target.label
                )));
                actions = actions.child(
                    button("copy-open", "Open copy")
                        .main()
                        .acts_on(revision)
                        .on_click(cx.listener(Self::open_copy)),
                );
            }
            Stage::Problem(message) => {
                card = card
                    .child(note(message.clone()).text_color(ui::WARNING))
                    .child(note("Your original conversation is still here."))
            }
        }
        actions = actions.child(
            button("copy-dismiss", close)
                .quiet()
                .acts_on(revision)
                .on_click(cx.listener(|s, _, w, cx| s.dismiss_copy(w, cx))),
        );
        div().size_full().relative().child(root).child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x050509a8))
                .flex()
                .items_center()
                .justify_center()
                .track_focus(&review.focus)
                .capture_key_down(cx.listener(|s, event: &KeyDownEvent, w, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        s.dismiss_copy(w, cx);
                    }
                }))
                .child(card.child(actions)),
        )
    }
}
