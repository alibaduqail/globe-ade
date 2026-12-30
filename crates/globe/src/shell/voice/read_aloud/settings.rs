use super::{Playback, Reply, Shell};
use crate::{
    press::Fixed,
    shell::{
        settings::Panel,
        voice::{
            helper::{self, Choice},
            preferences::{group, note},
        },
    },
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Input, InputEvent, InputState};
use serde::{Deserialize, Serialize};

const RATES: [(u16, &str); 6] = [
    (75, "0.75×"),
    (100, "1×"),
    (125, "1.25×"),
    (150, "1.5×"),
    (175, "1.75×"),
    (200, "2×"),
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub(in crate::shell::voice) struct Options {
    pub(super) voice: Option<String>,
    pub(super) skip_code: bool,
    speed: u16,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            voice: None,
            skip_code: true,
            speed: 100,
        }
    }
}

impl Options {
    pub(super) fn speed(&self) -> u16 {
        self.rate().0
    }

    fn rate(&self) -> (u16, &'static str) {
        RATES
            .iter()
            .copied()
            .find(|(rate, _)| *rate == self.speed)
            .unwrap_or(RATES[1])
    }

    pub(super) fn label(&self) -> &'static str {
        self.rate().1
    }
}

#[derive(Default)]
pub(super) enum Catalog {
    #[default]
    New,
    Loading,
    Voices(Vec<Choice>),
    Failed,
}

impl Shell {
    pub(in crate::shell::voice) fn load_reading_voices(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.voice.reader.catalog, Catalog::New) || self.panel != Some(Panel::Voice) {
            return;
        }
        if cfg!(test) || cx.background_executor().is_test() {
            self.voice.reader.catalog = Catalog::Failed;
            return;
        }
        self.voice.reader.catalog = Catalog::Loading;
        let voices = cx.background_spawn(async { helper::list::<Vec<Choice>>("voices") });
        cx.spawn(async move |this, cx| {
            let choices = voices.await;
            let _ = this.update(cx, |shell, cx| {
                shell.voice.reader.catalog = match choices {
                    Ok(choices) if !choices.is_empty() => Catalog::Voices(choices),
                    _ => Catalog::Failed,
                };
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn cycle_reading_speed(&mut self, cx: &mut Context<Self>) {
        let current = self.voice.preferences.reading().speed();
        let next = RATES
            .iter()
            .find(|(rate, _)| *rate > current)
            .unwrap_or(&RATES[0]);
        self.voice.preferences.reading_mut().speed = next.0;
        self.save_voice(cx);
        if let Some(session) = &self.voice.reader.session {
            if matches!(session.playback, Playback::Active(_, super::Phase::Paused)) {
                session.reply.refresh(cx);
            } else {
                self.restart_reading(cx);
            }
        }
    }

    fn stop_preview(&mut self, cx: &mut Context<Self>) {
        if self
            .voice
            .reader
            .session
            .as_ref()
            .is_some_and(|s| s.reply == Reply::Preview)
        {
            self.end_reading(cx);
        }
    }

    fn toggle_voice_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice.reader.filter.take().is_some() {
            self.focus_page(window, cx);
        } else {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("Filter by name or language"));
            cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
            input.focus_handle(cx).focus(window, cx);
            self.voice.reader.filter = Some(input);
        }
        cx.notify();
    }

    pub(in crate::shell::voice) fn read_aloud_panel(&self, cx: &mut Context<Self>) -> Div {
        let settings = self.voice.preferences.reading();
        let reader = &self.voice.reader;
        let preview = reader
            .session
            .as_ref()
            .filter(|s| s.reply == Reply::Preview);
        let playing = preview.is_some_and(|s| !matches!(s.playback, Playback::Error(_)));
        let voices = match &reader.catalog {
            Catalog::Voices(choices) => choices.as_slice(),
            _ => &[],
        };
        let selected = match &settings.voice {
            None => "System default",
            Some(id) => voices
                .iter()
                .find(|v| &v.id == id)
                .map_or("Unavailable · Choose another voice", |v| v.name.as_str()),
        };
        let picker = button("reading-voice", selected.to_owned())
            .selected(reader.filter.is_some())
            .max_w_full()
            .truncate()
            .acts_on(Fixed)
            .on_click(cx.listener(|s, _, w, cx| s.toggle_voice_picker(w, cx)));
        let preview_label = if playing { "Stop preview" } else { "Preview" };
        let mut panel = group("Read aloud")
            .child(note("System voices read replies on this Mac, including replies from connected servers. No microphone or API key is needed."))
            .child(div().flex().flex_wrap().items_center().gap(px(6.))
                .child(picker)
                .child(button("reading-preview", preview_label).small().acts_on(preview_label)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        if playing { s.end_reading(cx); } else { s.start_reading(Reply::Preview, None, cx); }
                    })))
                .child(button("reading-refresh", "Refresh voices").small().quiet()
                    .when(matches!(reader.catalog, Catalog::Loading), |b| b.off("Loading voices…"))
                    .acts_on(Fixed).on_click(cx.listener(|s, _, _, cx| {
                        s.voice.reader.catalog = Catalog::New;
                        s.load_reading_voices(cx);
                        cx.notify();
                    }))));
        if let Some(Playback::Error(error)) = preview.map(|s| &s.playback) {
            panel = panel.child(note(*error).text_color(ui::WARNING));
        } else if matches!(reader.catalog, Catalog::Failed) {
            panel = panel.child(
                note("Couldn’t list installed voices. Open the packaged app and refresh voices.")
                    .text_color(ui::WARNING),
            );
        }
        if let Some(filter) = &reader.filter {
            let query = filter.read(cx).value().trim().to_lowercase();
            let mut choices = std::iter::once((None, "System default"))
                .chain(voices.iter().map(|v| (Some(&v.id), v.name.as_str())))
                .enumerate()
                .filter(|(_, (_, name))| query.is_empty() || name.to_lowercase().contains(&query))
                .peekable();
            panel = panel.child(Input::new(filter).aria_label("Filter voices").w_full());
            if choices.peek().is_none() {
                panel = panel.child(note("No matching voices."));
            }
            panel = panel.child(
                div()
                    .id("reading-voices")
                    .max_h(px(180.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .children(choices.map(|(i, (id, name))| {
                        button(("reading-choice", i), name.to_owned())
                            .small()
                            .quiet()
                            .truncate()
                            .selected(id == settings.voice.as_ref())
                            .acts_on(id.cloned())
                            .on_click(cx.listener(|s, id: &Option<String>, w, cx| {
                                s.stop_preview(cx);
                                s.voice.preferences.reading_mut().voice.clone_from(id);
                                s.voice.reader.filter = None;
                                s.focus_page(w, cx);
                                s.save_voice(cx);
                            }))
                    })),
            );
        }
        let skip = settings.skip_code;
        panel
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .child("Speed")
                    .children(RATES.map(|(rate, label)| {
                        button(("reading-rate", rate as usize), label)
                            .small()
                            .selected(rate == settings.speed())
                            .acts_on(label)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.stop_preview(cx);
                                s.voice.preferences.reading_mut().speed = rate;
                                s.save_voice(cx);
                            }))
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child("Skip code blocks")
                    .child(
                        ui::switch("reading-skip-code", "Skip code blocks", skip)
                            .acts_on(if skip { "include" } else { "skip" })
                            .on_click(cx.listener(move |s, _, _, cx| {
                                s.voice.preferences.reading_mut().skip_code = !skip;
                                s.save_voice(cx);
                            })),
                    ),
            )
    }
}
