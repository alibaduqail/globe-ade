use super::{
    Mode, Panel, Preferences, Serial, Shell, Tone, View, button, column, hint, palette,
    palette_sample, row,
};
use globe_engine::engine::{Engine, cli::theme::Action};
use gpui::{App, Context, Div, FontWeight, Window, prelude::*, px};
use serde_json::Value;
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

const EXPIRED: &str = "The theme review ended or the active conversation changed.";
const UNAVAILABLE: &str = "Wait for Globe to finish loading a writable appearance profile.";

pub(super) enum Save {
    Apply(String, Value),
    Undo,
}

pub(super) struct Review {
    id: String,
    thread: String,
    proposal: palette::Proposal,
    revision: usize,
    expires: Instant,
    waiting: Option<Engine>,
}

// Leaving Settings, switching panels or closing the window declines a pending review.
impl Drop for Review {
    fn drop(&mut self) {
        if let Some(engine) = self.waiting.take() {
            engine.answer_desktop_tool(
                self.id.clone(),
                Err("The theme change was declined.".into()),
            );
        }
    }
}

fn label(mode: Mode) -> &'static str {
    match mode {
        Mode::System => "System",
        Mode::Light => "Light",
        Mode::Dark => "Dark",
    }
}

impl Review {
    pub(super) fn view(&self, current: &Preferences, cx: &Context<Shell>) -> Div {
        let next = &self.proposal.next;
        let mut body = column()
            .gap(px(10.))
            .child(
                gpui::div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Review the agent’s appearance change"),
            )
            .child(self.proposal.summary.clone())
            .child(hint(format!(
                "Appearance   {}  →  {}",
                label(current.mode),
                label(next.mode)
            )))
            .child(
                row()
                    .flex_wrap()
                    .child(
                        button("theme-review-decline", "Cancel")
                            .acts_on(self.id.clone())
                            .on_click(cx.listener(|s, id: &String, w, cx| {
                                if matches!(&s.appearance.view, View::Review(r) if r.id == *id) {
                                    s.close_settings(w, cx);
                                }
                            })),
                    )
                    .child(
                        button("theme-review-apply", "Apply changes")
                            .main()
                            .when(self.waiting.is_none(), |b| {
                                b.off("Checking the requesting thread…")
                            })
                            .acts_on(self.id.clone())
                            .on_click(
                                cx.listener(|s, id: &String, w, cx| s.approve_theme(id, w, cx)),
                            ),
                    ),
            )
            .child(hint(
                "Project colors and fonts stay the same. You can undo this change in Appearance.",
            ));
        if current.rows != next.rows {
            body = body.child(super::rows::review(&next.rows));
        }
        for tone in [Tone::Light, Tone::Dark] {
            let before = current.selected(tone);
            let after = next.selected(tone);
            let changed = before != after || current.colors_for(tone) != next.colors_for(tone);
            if changed || (current.mode != next.mode && next.mode.resolve(tone) == tone) {
                let title = if before == after {
                    format!("{}  ·  {after}", tone.key())
                } else {
                    format!("{}  ·  {before}  →  {after}", tone.key())
                };
                body =
                    body.child(title)
                        .child(palette_sample(tone, next.colors_for(tone), true, cx));
            }
        }
        body
    }
}

impl Shell {
    fn theme_origin(&self, thread: &str, window: &Window, cx: &App) -> bool {
        window.is_window_active()
            && self.welcome.is_none()
            && self.server_view().is_none()
            && self.question.is_none()
            && !self.overlaid()
            && self.profile.is_none()
            && self.forge_prompt.is_none()
            && self.panel.is_none_or(|p| p == Panel::Appearance)
            && self
                .chat_in_front(window, cx)
                .is_some_and(|chat| chat.read(cx).id() == thread)
    }

    pub(in crate::shell) fn theme_tool(
        &mut self,
        id: String,
        thread: String,
        action: Action,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let state = &self.appearance;
        let result = match action {
            _ if state.loading => Err(UNAVAILABLE),
            Action::Read(request) => palette::describe(
                &state.prefs,
                state.system,
                request.theme_id.as_ref().map(|id| id.0.as_str()),
            ),
            _ if state.unreadable || self.preferences.is_none() => Err(UNAVAILABLE),
            _ if !self.theme_origin(&thread, window, cx) => {
                Err("Bring the requesting local chat to the front to review this change.")
            }
            Action::Review(input) => {
                if state.writing.is_some()
                    || state.dialog.is_some()
                    || !matches!(state.view, View::Project | View::Themes)
                {
                    Err("Finish the current appearance change first.")
                } else {
                    match palette::propose(&state.prefs, *input) {
                        Err(why) => Err(why),
                        Ok(proposal) => {
                            self.open_panel(Panel::Appearance, window, cx);
                            self.appearance.view = View::Review(Box::new(Review {
                                id,
                                thread,
                                proposal,
                                revision: self.appearance.revision,
                                expires: Instant::now() + Duration::from_secs(300),
                                waiting: Some(self.engine.clone()),
                            }));
                            self.page_scroll.set_offset(Default::default());
                            self.focus_page(window, cx);
                            cx.notify();
                            return;
                        }
                    }
                }
            }
            Action::Apply { review } => {
                if let View::Review(r) = &state.view
                    && r.id == review
                    && r.thread == thread
                    && r.waiting.is_none()
                    && self.review_current(r, window, cx)
                {
                    let value = r.proposal.receipt.clone();
                    let next = r.proposal.next.clone();
                    self.appearance.view = View::Themes;
                    self.appearance.undo =
                        Some(std::mem::replace(&mut self.appearance.prefs, next));
                    self.save_appearance(Some(Save::Apply(id, value)), cx);
                    return;
                }
                Err(EXPIRED)
            }
        };
        self.engine
            .answer_desktop_tool(id, result.map_err(String::from));
    }

    fn review_current(&self, review: &Review, window: &Window, cx: &App) -> bool {
        self.panel == Some(Panel::Appearance)
            && self.theme_origin(&review.thread, window, cx)
            && self.appearance.revision == review.revision
            && Instant::now() < review.expires
    }

    fn approve_theme(&mut self, id: &str, w: &Window, cx: &mut Context<Self>) {
        if !matches!(&self.appearance.view, View::Review(r) if r.id == id && self.review_current(r, w, cx))
        {
            self.cancel_theme_tool(id, cx);
            return;
        }
        if let View::Review(r) = &mut self.appearance.view
            && let Some(engine) = r.waiting.take()
        {
            engine.answer_desktop_tool(id.into(), Ok(Value::String(id.into())));
            cx.notify();
        }
    }

    pub(in crate::shell) fn cancel_theme_tool(&mut self, id: &str, cx: &mut Context<Self>) {
        if matches!(&self.appearance.view, View::Review(r) if r.id == id) {
            self.clear_theme_tool(cx);
        }
    }

    pub(in crate::shell) fn clear_theme_tool(&mut self, cx: &mut Context<Self>) {
        if matches!(self.appearance.view, View::Review(_)) {
            self.appearance.view = View::Themes;
            self.appearance.notice = Some(EXPIRED);
            cx.notify();
        }
    }

    pub(super) fn theme_saved(
        &mut self,
        change: Save,
        revision: usize,
        saved: bool,
        cx: &mut Context<Self>,
    ) {
        let result = if self.appearance.revision != revision {
            Err("Appearance changed again. Read the current theme before continuing.".to_string())
        } else if saved {
            if matches!(change, Save::Undo) {
                self.appearance.undo = None;
            }
            Ok(())
        } else {
            if let Some(previous) = self.appearance.undo.take() {
                self.appearance.prefs = previous;
                self.appearance.apply(cx);
            }
            self.appearance.problem =
                Some("Couldn’t save the theme. The previous appearance was restored.");
            Err("Couldn’t save this theme. Check the local appearance profile.".into())
        };
        if let Save::Apply(id, value) = change {
            self.engine.answer_desktop_tool(id, result.map(|()| value));
        }
        cx.notify();
    }

    pub(super) fn theme_undo_bar(&self, cx: &Context<Self>) -> Div {
        row()
            .flex_wrap()
            .pb(px(8.))
            .child(hint("Agent changes applied"))
            .child(
                button("theme-agent-undo", "Undo change")
                    .small()
                    .acts_on(Serial(self.appearance.revision))
                    .on_click(cx.listener(|s, _, _, cx| {
                        let state = &mut s.appearance;
                        if let Some(previous) = &mut state.undo {
                            std::mem::swap(&mut state.prefs, previous);
                            s.save_appearance(Some(Save::Undo), cx);
                        }
                    })),
            )
    }
}
