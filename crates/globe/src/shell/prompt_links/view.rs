use super::{CopyPromptLink, CopyPromptLinkWithRepo, OpenPromptLink, Review, Shell, Stage};
use crate::{
    models,
    press::Serial,
    ui::{self, button, pt},
};
use gpui::{prelude::*, *};
use gpui_component::input::Input;

fn detail(text: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .text_size(pt(13.))
        .line_height(pt(18.))
        .text_color(ui::MUTED)
        .whitespace_normal()
        .child(text.into())
}

fn heading(title: &'static str) -> Div {
    div()
        .font_weight(FontWeight::SEMIBOLD)
        .text_size(pt(18.))
        .text_color(ui::STRONG)
        .child(title)
}

impl Shell {
    pub(in crate::shell) fn prompt_links_view(
        &mut self,
        root: Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let Some(dialog) = &self.prompt_links.dialog else {
            return root
                .on_action(
                    cx.listener(|s, _: &OpenPromptLink, w, cx| s.open_prompt_link_dialog(w, cx)),
                )
                .on_action(cx.listener(|s, _: &CopyPromptLink, w, cx| {
                    let chat = s.focused_chat(w, cx);
                    s.copy_prompt_link(&chat, false, w, cx);
                }))
                .on_action(cx.listener(|s, _: &CopyPromptLinkWithRepo, w, cx| {
                    let chat = s.focused_chat(w, cx);
                    s.copy_prompt_link(&chat, true, w, cx);
                }));
        };
        let revision = Serial(self.prompt_links.revision);
        let mut card = div()
            .id(("prompt-panel", revision.0))
            .debug_selector(|| "prompt-review".into())
            .occlude()
            .w(px(548.))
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
            .gap(px(12.));
        let cancel = button("prompt-cancel", "Cancel")
            .quiet()
            .acts_on(revision)
            .on_click(cx.listener(|s, shown: &Serial, w, cx| {
                if shown.0 == s.prompt_links.revision {
                    s.dismiss_prompt_link(w, cx);
                }
            }));
        let mut actions = div().flex().flex_wrap().gap(px(8.)).flex_shrink_0();
        match &dialog.stage {
            Stage::Paste(input) => {
                let input = input.clone();
                card = card
                    .child(heading("Open a prompt link"))
                    .child(detail(
                        "Paste a link to review the prompt and choose where to use it.",
                    ))
                    .child(Input::new(&input).aria_label("Prompt link").w_full());
                actions = actions.child(
                    button("prompt-preview", "Review link")
                        .main()
                        .acts_on(revision)
                        .on_click(
                            cx.listener(move |s, _, w, cx| s.read_prompt_field(&input, w, cx)),
                        ),
                );
            }
            Stage::Problem(message) => {
                card = card
                    .child(heading("Couldn’t open this link"))
                    .child(detail(*message).text_color(ui::WARNING));
            }
            Stage::Searching => {
                card = card
                    .child(heading("Finding the project"))
                    .child(detail("Checking the repositories already open in Globe…"));
            }
            Stage::Review(review, confirm) => {
                card = card.child(review.body(*confirm, window, cx));
                if let Some(index) = confirm {
                    actions = actions.child(
                        button("prompt-replace", "Replace draft text")
                            .danger()
                            .acts_on((revision, Serial(*index)))
                            .on_click(cx.listener(Self::accept_prompt_link)),
                    );
                } else {
                    for (i, choice) in review.choices.iter().enumerate() {
                        let button = button(choice.selector, choice.label.clone());
                        let button = if i == 0 { button.main() } else { button };
                        actions = actions.child(
                            button
                                .acts_on((revision, Serial(i)))
                                .on_click(cx.listener(Self::accept_prompt_link)),
                        );
                    }
                }
            }
        }
        // Keep the composer outside this focus path, including its Enter and
        // approval shortcuts. Only the review's buttons may apply a link.
        div().size_full().relative().child(root).child(
            div()
                .absolute()
                .inset_0()
                .occlude()
                .bg(rgba(0x050509a8))
                .flex()
                .items_center()
                .justify_center()
                .track_focus(&dialog.focus)
                .capture_key_down(cx.listener(|s, event: &KeyDownEvent, w, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        s.dismiss_prompt_link(w, cx);
                    }
                }))
                .child(card.child(actions.child(cancel))),
        )
    }
}

impl Review {
    fn body(&self, confirm: Option<usize>, window: &Window, cx: &App) -> Div {
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(11.))
            .flex_shrink_0()
            .min_w_0()
            .child(heading(if confirm.is_some() {
                "Replace this draft?"
            } else if self.prompt.is_none() {
                "Review thread link"
            } else {
                "Review prompt link"
            }))
            .child(
                detail(self.subject.clone())
                    .text_color(ui::TEXT)
                    .font_weight(FontWeight::MEDIUM),
            );
        if let Some(index) = confirm {
            let choice = &self.choices[index];
            let attachments = choice.draft().is_some_and(|(_, n)| n > 0);
            body=body.child(detail(if attachments {
                "This replaces unsent text and keeps the existing attachments. Check them before sending."
            } else {
                "This will replace the thread’s unsent text. Cancel to keep your draft."
            }).text_color(ui::WARNING));
        } else if let Some(notice) = self.notice {
            body = body.child(detail(notice).text_color(ui::WARNING));
        }
        if let Some(prompt) = &self.prompt {
            if prompt.hidden != 0 {
                let warning = format!(
                    "Removed {} hidden character{}. Check the full prompt before using it.",
                    prompt.hidden,
                    if prompt.hidden == 1 { "" } else { "s" }
                );
                body = body.child(
                    ui::said("prompt-hidden", Role::Alert, &warning)
                        .debug_selector(|| "prompt-hidden".into())
                        .child(detail(warning).text_color(ui::WARNING)),
                );
            }
            body = body.child(
                div()
                    .id("prompt-text")
                    .w_full()
                    .overflow_y_scroll()
                    .max_h((window.viewport_size().height * 0.36).clamp(px(96.), px(300.)))
                    .rounded(px(9.))
                    .p(px(12.))
                    .bg(ui::RAISED)
                    .whitespace_normal()
                    .text_size(pt(14.))
                    .line_height(pt(21.))
                    .text_color(ui::STRONG)
                    .child(prompt.text.clone()),
            );
        }
        if confirm.is_none()
            && let Some((_, selection)) = &self.model
        {
            let name = selection
                .model
                .as_ref()
                .map(|m| models::name(m, cx))
                .unwrap_or_else(|| "your usual model".into());
            if selection.exact {
                body = body.child(detail(format!(
                    "New drafts will use {name}. Existing threads keep their model."
                )));
            } else {
                let warning = format!(
                    "The requested provider or model is unavailable. New drafts will use {name}."
                );
                body = body.child(
                    ui::said("prompt-fallback", Role::Status, &warning)
                        .debug_selector(|| "prompt-fallback".into())
                        .child(detail(warning).text_color(ui::WARNING)),
                );
            }
        }
        if self.prompt.is_some() {
            body = body.child(detail(
                "Nothing is sent. You can edit the draft before sending.",
            ));
        }
        body
    }
}
