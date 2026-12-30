use super::{
    Shell,
    helper::{self, Access, Catalog, Choice, Failure, Options},
};
use crate::{
    press::Fixed,
    saved_file,
    shell::{settings::Panel, shortcuts},
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Textarea, TextareaState};
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub(super) enum Shortcut {
    #[default]
    Auto,
    Hold,
    Toggle,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
struct Settings {
    enabled: bool,
    shortcut: Shortcut,
    options: Options,
    reading: super::read_aloud::Options,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: true,
            shortcut: Shortcut::Auto,
            options: Options::default(),
            reading: Default::default(),
        }
    }
}

fn read(file: &Path) -> io::Result<Settings> {
    const LIMIT: u64 = 16 << 10;
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let input = match rustix::fs::open(file, flags, Mode::empty()) {
        Err(rustix::io::Errno::NOENT) => return Ok(Settings::default()),
        Err(e) => return Err(e.into()),
        Ok(fd) => File::from(fd),
    };
    let meta = input.metadata()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = Vec::new();
    input.take(LIMIT + 1).read_to_end(&mut data)?;
    if data.len() as u64 > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&data)?)
}

fn write(file: &Path, settings: &Settings) -> io::Result<()> {
    let directory = file.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let pending = saved_file::prepare(directory, |out| Ok(serde_json::to_writer(out, settings)?))?;
    pending.persist(file)?;
    Ok(())
}

#[derive(Default, PartialEq)]
enum Load {
    #[default]
    New,
    Reading,
    Ready,
}

#[derive(Default)]
enum Devices {
    #[default]
    Unknown,
    Reading,
    Ready(Catalog),
    Failed,
}

#[derive(Clone, Copy, PartialEq)]
enum Picker {
    Language,
    Microphone,
}

#[derive(Default)]
pub(super) struct Preferences {
    settings: Settings,
    load: Load,
    devices: Devices,
    picker: Option<Picker>,
    words: Option<Entity<TextareaState>>,
    problem: Option<&'static str>,
    write: Option<Task<()>>,
}

impl Preferences {
    pub(super) fn loaded(&self) -> bool {
        self.load == Load::Ready
    }

    pub(super) fn reading(&self) -> &super::read_aloud::Options {
        &self.settings.reading
    }

    pub(super) fn reading_mut(&mut self) -> &mut super::read_aloud::Options {
        &mut self.settings.reading
    }

    pub(super) fn enabled(&self) -> bool {
        self.load == Load::Ready && self.settings.enabled
    }

    pub(super) fn options(&self) -> &Options {
        &self.settings.options
    }

    pub(super) fn shortcut(&self) -> Shortcut {
        self.settings.shortcut
    }
}

fn permission(access: &Access) -> &'static str {
    match access {
        Access::Ask => "Ask on first use",
        Access::Allowed => "Allowed",
        Access::Denied => "Denied",
        Access::Restricted => "Restricted",
    }
}

pub(super) fn note(text: impl Into<SharedString>) -> Div {
    div()
        .text_color(ui::MUTED)
        .text_size(ui::pt(13.))
        .whitespace_normal()
        .child(text.into())
}

pub(super) fn group(title: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(8.))
        .p(px(14.))
        .rounded(px(10.))
        .border_1()
        .border_color(ui::BORDER)
        .bg(ui::RAISED)
        .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
}

impl Shell {
    pub(super) fn prepare_voice(&mut self, cx: &mut Context<Self>) {
        let prefs = &mut self.voice.preferences;
        if prefs.load == Load::New {
            if let Some(file) = self
                .preferences
                .as_ref()
                .map(|p| p.with_file_name("voice.json"))
            {
                prefs.load = Load::Reading;
                let load = cx.background_spawn(async move { read(&file) });
                cx.spawn(async move |this, cx| {
                    let result = load.await;
                    let _ = this.update(cx, |shell, cx| {
                        let prefs = &mut shell.voice.preferences;
                        prefs.load = Load::Ready;
                        match result {
                            Ok(settings) => prefs.settings = settings,
                            Err(_) => {
                                prefs.settings.enabled = false;
                                prefs.problem =
                                    Some("Couldn’t read Voice settings. Dictation is off.");
                            }
                        }
                        shell.voice_changed(cx);
                    });
                })
                .detach();
            } else {
                prefs.load = Load::Ready;
            }
        }
        if self.panel != Some(Panel::Voice) || !prefs.enabled() {
            prefs.picker = None;
            prefs.words = None;
            if !matches!(prefs.devices, Devices::Reading) {
                prefs.devices = Devices::Unknown;
            }
        } else if matches!(prefs.devices, Devices::Unknown) {
            self.refresh_voice_devices(cx);
        }
    }

    fn refresh_voice_devices(&mut self, cx: &mut Context<Self>) {
        let prefs = &mut self.voice.preferences;
        prefs.picker = None;
        if cfg!(test) || cx.background_executor().is_test() {
            prefs.devices = Devices::Failed;
            return;
        }
        prefs.devices = Devices::Reading;
        let load = cx.background_spawn(async { helper::catalog() });
        cx.spawn(async move |this, cx| {
            let result = load.await;
            let _ = this.update(cx, |shell, cx| {
                shell.voice.preferences.devices = if shell.panel == Some(Panel::Voice) {
                    result.map_or(Devices::Failed, Devices::Ready)
                } else {
                    Devices::Unknown
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(super) fn save_voice(&mut self, cx: &mut Context<Self>) {
        let prefs = &mut self.voice.preferences;
        prefs.problem = None;
        if let Some(file) = self
            .preferences
            .as_ref()
            .map(|p| p.with_file_name("voice.json"))
        {
            let settings = prefs.settings.clone();
            let previous = prefs.write.take();
            prefs.write = Some(cx.spawn(async move |this, cx| {
                if let Some(write) = previous {
                    write.await;
                }
                let result = cx
                    .background_spawn(async move { write(&file, &settings) })
                    .await;
                if result.is_err() {
                    let _ = this.update(cx, |shell, cx| {
                        shell.voice.preferences.problem =
                            Some("Couldn’t save Voice settings. Changes apply until you quit.");
                        cx.notify();
                    });
                }
            }));
        }
        self.voice_changed(cx);
    }

    fn voice_choices(&self, kind: Picker, choices: &[Choice], cx: &Context<Self>) -> Div {
        let prefs = &self.voice.preferences;
        let (id, title, default, current) = match kind {
            Picker::Language => (
                "voice-language",
                "Language",
                "Auto · Mac language",
                &prefs.options().language,
            ),
            Picker::Microphone => (
                "voice-input",
                "Microphone",
                "System default",
                &prefs.options().microphone,
            ),
        };
        let selected = match current {
            None => default,
            Some(value) => choices
                .iter()
                .find(|c| c.id == *value)
                .map_or("Unavailable · Choose another", |c| c.name.as_str()),
        };
        let open = prefs.picker == Some(kind);
        group(title)
            .when(kind == Picker::Language, |s| {
                s.child(note("Choose a language installed for on-device dictation on this Mac."))
            })
            .when(kind == Picker::Microphone && choices.is_empty(), |s| {
                s.child(note("Allow microphone access when you first dictate, then refresh to see available inputs."))
            })
            .child(
                button(id, selected.to_owned())
                    .max_w_full()
                    .truncate()
                    .selected(open)
                    .acts_on(title)
                    .on_click(cx.listener(move |s, _, _, cx| {
                        s.voice.preferences.picker = (!open).then_some(kind);
                        cx.notify();
                    })),
            )
            .when(open, |view| {
                let items = std::iter::once((None, default.to_owned()))
                    .chain(choices.iter().map(|c| (Some(c.id.clone()), c.name.clone())));
                view.child(
                    div()
                        .id("voice-choices")
                        .max_h(px(200.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .children(items.enumerate().map(|(i, (value, name))| {
                            button(("voice-option", i), name)
                                .small()
                                .quiet()
                                .truncate()
                                .selected(value == *current)
                                .acts_on(value)
                                .on_click(cx.listener(move |s, value: &Option<String>, _, cx| {
                                    let prefs = &mut s.voice.preferences;
                                    match kind {
                                        Picker::Language => {
                                            prefs.settings.options.language.clone_from(value)
                                        }
                                        Picker::Microphone => {
                                            prefs.settings.options.microphone.clone_from(value)
                                        }
                                    }
                                    prefs.picker = None;
                                    s.save_voice(cx);
                                }))
                        })),
                )
            })
    }

    fn save_voice_dictionary(&mut self, cx: &mut Context<Self>) {
        let prefs = &mut self.voice.preferences;
        let Some(input) = &prefs.words else {
            return;
        };
        let words = input.read(cx).value();
        let terms: Vec<_> = words
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(101)
            .collect();
        if terms.len() > 100
            || terms
                .iter()
                .any(|term| term.len() > 64 || term.contains(char::is_control))
        {
            prefs.problem = Some(
                "Use up to 100 terms, each 64 UTF-8 bytes or fewer, without control characters.",
            );
            return cx.notify();
        }
        prefs.settings.options.dictionary = terms.into_iter().map(str::to_owned).collect();
        prefs.words = None;
        self.save_voice(cx);
    }

    fn voice_dictionary(&self, cx: &Context<Self>) -> Div {
        let prefs = &self.voice.preferences;
        let group = group("Your dictionary").child(note(
            "Help Apple Speech recognize names and technical terms. Enter one per line, up to 100.",
        ));
        let Some(input) = &prefs.words else {
            return group.child(
                button(
                    "voice-edit-words",
                    format!("Edit dictionary · {}", prefs.options().dictionary.len()),
                )
                .acts_on(Fixed)
                .on_click(cx.listener(|s, _, w, cx| {
                    let prefs = &mut s.voice.preferences;
                    let words = prefs.options().dictionary.join("\n");
                    let field = cx.new(|cx| {
                        TextareaState::new(w, cx)
                            .auto_grow(3, 7)
                            .default_value(words)
                    });
                    field.focus_handle(cx).focus(w, cx);
                    prefs.words = Some(field);
                    cx.notify();
                })),
            );
        };
        let save = button("voice-save-words", "Save dictionary")
            .main()
            .acts_on(input.entity_id())
            .on_click(cx.listener(|s, _, _, cx| s.save_voice_dictionary(cx)));
        let cancel = button("voice-cancel-words", "Cancel")
            .quiet()
            .acts_on(Fixed)
            .on_click(cx.listener(|s, _, _, cx| {
                s.voice.preferences.words = None;
                s.voice.preferences.problem = None;
                cx.notify();
            }));
        group
            .child(Textarea::new(input).aria_label("Dictionary terms").w_full())
            .when_some(prefs.problem, |s, error| {
                s.child(note(error).text_color(ui::WARNING))
            })
            .child(div().flex().gap(px(8.)).child(save).child(cancel))
    }

    pub(in crate::shell) fn voice_panel(&self, cx: &mut Context<Self>) -> Div {
        let prefs = &self.voice.preferences;
        if prefs.load != Load::Ready {
            return note("Loading Voice settings…");
        }
        let enabled = prefs.enabled();
        let toggle = ui::switch("voice-enabled", "Enable dictation", enabled)
            .acts_on(if enabled { "disable" } else { "enable" })
            .on_click(cx.listener(move |s, _, _, cx| {
                s.voice.preferences.settings.enabled = !enabled;
                s.save_voice(cx);
            }));
        let destination = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child("On this Mac (Apple Speech)")
            .child(toggle);
        let privacy = note(
            "Audio stays on this Mac. Globe adds the transcript to your editable draft and never sends it automatically.",
        );
        let mut panel = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.read_aloud_panel(cx))
            .child(group("Transcribe with").child(destination).child(privacy))
            .when_some(
                prefs.problem.filter(|_| prefs.words.is_none()),
                |v, text| v.child(note(text).text_color(ui::WARNING)),
            );
        if !enabled {
            return panel;
        }
        let refresh = button("voice-refresh", "Refresh")
            .small()
            .acts_on(Fixed)
            .on_click(cx.listener(|s, _, _, cx| s.refresh_voice_devices(cx)));
        match &prefs.devices {
            Devices::Ready(catalog) => {
                panel = panel
                    .child(
                        group("Access")
                            .child(note(format!(
                                "Microphone · {}   Speech Recognition · {}",
                                permission(&catalog.microphone),
                                permission(&catalog.speech)
                            )))
                            .child(note(
                                "Change access in System Settings → Privacy & Security.",
                            ))
                            .child(refresh),
                    )
                    .child(self.voice_choices(Picker::Language, &catalog.languages, cx))
                    .child(self.voice_choices(Picker::Microphone, &catalog.microphones, cx));
            }
            Devices::Failed => {
                panel = panel.child(
                    group("Access")
                        .child(note(Failure::Helper.message()).text_color(ui::WARNING))
                        .child(refresh),
                )
            }
            _ => panel = panel.child(note("Checking available inputs…")),
        }
        let punctuation = prefs.options().punctuation;
        let keys = shortcuts::label(&super::ToggleVoice, cx);
        let modes = [
            ("Auto", Shortcut::Auto),
            ("Hold", Shortcut::Hold),
            ("Toggle", Shortcut::Toggle),
        ]
        .into_iter()
        .map(|(label, mode)| {
            button(label, label)
                .small()
                .selected(prefs.shortcut() == mode)
                .acts_on(label)
                .on_click(cx.listener(move |s, _, _, cx| {
                    s.voice.preferences.settings.shortcut = mode;
                    s.save_voice(cx);
                }))
        });
        let shortcut = group("Dictation shortcut")
            .child(note(if keys.is_empty() {
                "Assign a shortcut in Keyboard shortcuts, or use the microphone in the composer.".to_owned()
            } else {
                format!("{keys} starts dictation. Press Esc to discard. Recording stops after five minutes.")
            }))
            .child(div().flex().gap(px(6.)).children(modes))
            .child(note(match prefs.shortcut() {
                Shortcut::Auto => "Tap to start and stop, or hold while speaking.",
                Shortcut::Hold => "Hold the shortcut while speaking. Release it to stop.",
                Shortcut::Toggle => "Press once to start and again to stop.",
            }));
        let toggle = ui::switch("voice-punctuation", "Automatic punctuation", punctuation)
            .acts_on(if punctuation { "disable" } else { "enable" })
            .on_click(cx.listener(move |s, _, _, cx| {
                s.voice.preferences.settings.options.punctuation = !punctuation;
                s.save_voice(cx);
            }));
        let recognition = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child("Automatic punctuation · macOS 13 or later")
            .child(toggle);
        panel
            .child(shortcut)
            .child(group("Recognition").child(recognition))
            .child(self.voice_dictionary(cx))
    }
}
