use super::{
    Enabled, Panel, Shell, State,
    helper::{Access, Cancel, Event, Failure, Request, Watch},
};
use crate::{
    press::Fixed,
    saved_file,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use rustix::fs::{Mode, OFlags};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{self, Read},
    path::Path,
};

#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
enum Shortcut {
    #[default]
    Off,
    S,
    P,
    Five,
}

impl Shortcut {
    fn argument(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::S => Some("s"),
            Self::P => Some("p"),
            Self::Five => Some("five"),
        }
    }

    fn keys(self) -> Option<&'static str> {
        match self {
            Self::Off => None,
            Self::S => Some("secondary-ctrl-alt-s"),
            Self::P => Some("secondary-ctrl-alt-p"),
            Self::Five => Some("secondary-ctrl-alt-5"),
        }
    }

    fn occupied(self, cx: &App) -> bool {
        self.keys()
            .and_then(|keys| Keystroke::parse_with_os(keys, cx.platform_info().os).ok())
            .is_some_and(|key| !cx.all_bindings_for_input(&[key]).is_empty())
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Settings {
    enabled: bool,
    pub name: bool,
    pub text: bool,
    pub sound: bool,
    pub flash: bool,
    pub animation: bool,
    shortcut: Shortcut,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            enabled: false,
            name: true,
            text: false,
            sound: false,
            flash: false,
            animation: true,
            shortcut: Shortcut::Off,
        }
    }
}

fn read(path: &Path) -> io::Result<Settings> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match rustix::fs::open(path, flags, Mode::empty()) {
        Ok(fd) => File::from(fd),
        Err(rustix::io::Errno::NOENT) => return Ok(Settings::default()),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut data = Vec::new();
    file.take(4097).read_to_end(&mut data)?;
    if data.len() > 4096 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(serde_json::from_slice(&data)?)
}

fn write(path: &Path, settings: Settings) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    let file = saved_file::prepare(parent, |out| Ok(serde_json::to_writer(out, &settings)?))?;
    file.persist(path)?;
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
enum Permission {
    #[default]
    Unknown,
    Checking {
        _cancel: Cancel,
        _task: Task<()>,
    },
    Ready(Access),
    Failed(Failure),
}

#[derive(Default)]
enum Registration {
    #[default]
    Off,
    Listening {
        chord: Shortcut,
        ready: bool,
        _watch: Watch,
        _task: Task<()>,
    },
    Failed(Shortcut, Failure),
}

#[derive(Default)]
pub(super) struct Preferences {
    pub settings: Settings,
    load: Load,
    access: Permission,
    registration: Registration,
    saving: Option<Task<()>>,
    problem: Option<&'static str>,
}

impl Preferences {
    pub(super) fn enabled(&self) -> bool {
        self.load == Load::Ready && self.settings.enabled
    }
}

fn note(text: impl Into<SharedString>) -> Div {
    div()
        .whitespace_normal()
        .text_size(ui::pt(13.))
        .text_color(ui::MUTED)
        .child(text.into())
}

fn group(label: &'static str) -> Div {
    div()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(14.))
        .rounded(px(10.))
        .border_1()
        .border_color(ui::BORDER)
        .bg(ui::RAISED)
        .child(div().font_weight(FontWeight::SEMIBOLD).child(label))
}

fn toggle(
    id: &'static str,
    label: &'static str,
    mut current: Settings,
    field: fn(&mut Settings) -> &mut bool,
    cx: &mut Context<Shell>,
) -> Div {
    let on = *field(&mut current);
    let control = ui::switch(id, label, on)
        .acts_on(if on { "disable" } else { "enable" })
        .on_click(cx.listener(move |s, _, w, cx| {
            let prefs = &mut s.snapshots.preferences;
            let old = prefs.settings.text;
            *field(&mut prefs.settings) = !on;
            if old != prefs.settings.text {
                prefs.access = Permission::Unknown;
            }
            s.save_snapshot_settings(w, cx);
        }));
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(10.))
        .child(div().min_w_0().whitespace_normal().child(label))
        .child(control)
}

fn permission_row(text: bool, allowed: bool, cx: &mut Context<Shell>) -> Div {
    let (label, id, url) = if text {
        (
            "Accessibility",
            "snapshot-access-text",
            "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
        )
    } else {
        (
            "Screen Recording",
            "snapshot-access-screen",
            "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
        )
    };
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .child(format!(
            "{label} · {}",
            if allowed { "Allowed" } else { "Not allowed" }
        ))
        .child(
            div()
                .flex()
                .gap(px(6.))
                .when(!allowed, |row| {
                    row.child(
                        button(id, "Request access")
                            .small()
                            .name(format!("Request {label} access"))
                            .acts_on(id)
                            .on_click(cx.listener(move |s, _, _, cx| {
                                let request = if text {
                                    Request::AskText
                                } else {
                                    Request::AskScreen
                                };
                                s.check_snapshot_access(request, cx);
                            })),
                    )
                })
                .child(
                    button((ElementId::from(id), "open"), "Open Settings")
                        .small()
                        .quiet()
                        .name(format!("Open {label} settings"))
                        .acts_on(url)
                        .on_click(|url, _, cx| cx.open_url(url)),
                ),
        )
}

impl Shell {
    pub(in crate::shell) fn snapshot_shortcut(&self) -> Option<&'static str> {
        match self.snapshots.preferences.registration {
            Registration::Listening { chord, .. } => chord.keys(),
            _ => None,
        }
    }

    pub(in crate::shell) fn recheck_snapshot_shortcut(&mut self, cx: &App) {
        let registration = &mut self.snapshots.preferences.registration;
        if let Registration::Listening { chord, .. } = registration
            && chord.occupied(cx)
        {
            *registration = Registration::Failed(*chord, Failure::ShortcutInUse);
        }
    }

    pub(in crate::shell) fn snapshots_panel(&self, cx: &mut Context<Self>) -> Div {
        let prefs = &self.snapshots.preferences;
        if prefs.load != Load::Ready {
            return note("Loading SnapShots settings…");
        }
        let settings = prefs.settings;
        let mut panel = div().flex().flex_col().gap(px(12.))
            .child(group("Window capture")
                .child(toggle("snapshots-enabled", "Enable SnapShots", settings, |s| &mut s.enabled, cx))
                .child(note("Choose a window from the camera button in a local draft. Globe saves one image with the draft. Review the picture and any added text before you send.")))
            .when_some(prefs.problem, |panel, why| panel.child(note(why).text_color(ui::WARNING)));
        if !prefs.enabled() {
            return panel;
        }
        let details = group("What to include")
            .child(toggle("snapshot-name", "App name and window title", settings, |s| &mut s.name, cx))
            .child(toggle("snapshot-text", "Include app text", settings, |s| &mut s.text, cx))
            .child(note("Window titles and visible app text can contain private information. They appear as editable text in the draft. Apps that don’t share text still work with images."));
        let mut access = group("Access on this Mac");
        access = match &prefs.access {
            Permission::Unknown | Permission::Checking { .. } => access.child(note("Checking access…")),
            Permission::Failed(why) => access.child(note(why.message()).text_color(ui::WARNING)),
            Permission::Ready(accessibility) => access
                .child(permission_row(false, accessibility.screen, cx))
                .when(settings.text, |section| section.child(
                    permission_row(true, accessibility.accessibility == Some(true), cx)))
                .child(note("Change access in System Settings → Privacy & Security. You may need to reopen Globe ADE after granting access.")),
        };
        if !matches!(prefs.access, Permission::Checking { .. }) {
            access = access.child(
                div().flex().child(
                    button("snapshot-access-refresh", "Check again")
                        .small()
                        .acts_on(Fixed)
                        .on_click(cx.listener(|s, _, _, cx| {
                            let text = s.snapshots.preferences.settings.text;
                            s.check_snapshot_access(Request::Status { text }, cx);
                        })),
                ),
            );
        }
        let choices = [
            ("Off", Shortcut::Off),
            ("S", Shortcut::S),
            ("P", Shortcut::P),
            ("5", Shortcut::Five),
        ];
        let buttons = choices.into_iter().map(|(label, chord)| {
            button((ElementId::from("snapshot-shortcut"), label), label)
                .small()
                .selected(settings.shortcut == chord)
                .acts_on(label)
                .on_click(cx.listener(move |s, _, w, cx| {
                    s.snapshots.preferences.settings.shortcut = chord;
                    s.save_snapshot_settings(w, cx);
                }))
        });
        let mut shortcut = group("Global shortcut")
            .child(note("Hold Control + Option + Command and press a key below to attach the front window and return to Globe. In Globe, the shortcut opens the window picker."))
            .child(div().flex().gap(px(6.)).children(buttons));
        shortcut = match prefs.registration {
            Registration::Off => {
                shortcut.child(note("Off. Use the camera button or command palette."))
            }
            Registration::Listening { ready: true, .. } => {
                shortcut.child(note("Active. macOS reports only this shortcut to Globe."))
            }
            Registration::Listening { .. } => shortcut.child(note("Registering shortcut…")),
            Registration::Failed(chord, why) => shortcut
                .child(note(why.message()).text_color(ui::WARNING))
                .child(
                    div().flex().child(
                        button("snapshot-shortcut-retry", "Try again")
                            .small()
                            .acts_on(chord.argument())
                            .on_click(cx.listener(move |s, _, w, cx| {
                                s.register_snapshot_shortcut(chord, w, cx);
                                cx.notify();
                            })),
                    ),
                ),
        };
        panel = panel.child(details).child(access).child(shortcut);
        panel.child(
            group("After attaching")
                .child(toggle(
                    "snapshot-sound",
                    "Play the system sound",
                    settings,
                    |s| &mut s.sound,
                    cx,
                ))
                .child(toggle(
                    "snapshot-flash",
                    "Flash the window border",
                    settings,
                    |s| &mut s.flash,
                    cx,
                ))
                .child(toggle(
                    "snapshot-animation",
                    "Animate the confirmation",
                    settings,
                    |s| &mut s.animation,
                    cx,
                ))
                .child(note("Reduce Motion turns off the flash and animation.")),
        )
    }

    pub(super) fn prepare_snapshots(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prefs = &mut self.snapshots.preferences;
        if prefs.load == Load::New {
            if let Some(path) = self
                .preferences
                .as_ref()
                .map(|p| p.with_file_name("snapshots.json"))
            {
                prefs.load = Load::Reading;
                let load = cx.background_spawn(async move { read(&path) });
                cx.spawn_in(window, async move |this, cx| {
                    let settings = load.await;
                    let _ = this.update_in(cx, |s, w, cx| {
                        let prefs = &mut s.snapshots.preferences;
                        prefs.load = Load::Ready;
                        match settings {
                            Ok(settings) => prefs.settings = settings,
                            Err(_) => {
                                prefs.problem =
                                    Some("Couldn’t read SnapShots settings. Capture is off.")
                            }
                        }
                        s.apply_snapshot_settings(w, cx);
                    });
                })
                .detach();
                return;
            }
            prefs.load = Load::Ready;
        }
        if self.panel != Some(Panel::Snapshots) || !prefs.enabled() {
            prefs.access = Permission::Unknown;
        } else if matches!(prefs.access, Permission::Unknown) {
            let text = prefs.settings.text;
            self.check_snapshot_access(Request::Status { text }, cx);
        }
    }

    fn save_snapshot_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prefs = &mut self.snapshots.preferences;
        prefs.problem = None;
        let settings = prefs.settings;
        if let Some(path) = self
            .preferences
            .as_ref()
            .map(|p| p.with_file_name("snapshots.json"))
        {
            let previous = prefs.saving.take();
            prefs.saving = Some(cx.spawn(async move |this, cx| {
                if let Some(previous) = previous {
                    previous.await;
                }
                let saved = cx
                    .background_spawn(async move { write(&path, settings) })
                    .await;
                if saved.is_err() {
                    let _ = this.update(cx, |s, cx| {
                        s.snapshots.preferences.problem =
                            Some("Couldn’t save SnapShots settings. Changes apply until you quit.");
                        cx.notify();
                    });
                }
            }));
        }
        self.apply_snapshot_settings(window, cx);
    }

    fn apply_snapshot_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prefs = &mut self.snapshots.preferences;
        let enabled = prefs.enabled();
        if !enabled {
            self.snapshots.state = State::Idle;
            prefs.access = Permission::Unknown;
        }
        if cx.try_global::<Enabled>().is_some_and(|e| e.0) != enabled {
            cx.set_global(Enabled(enabled));
            cx.refresh_windows();
        }
        let chord = if enabled {
            prefs.settings.shortcut
        } else {
            Shortcut::Off
        };
        let current = match prefs.registration {
            Registration::Off => Shortcut::Off,
            Registration::Listening { chord, .. } | Registration::Failed(chord, _) => chord,
        };
        if chord != current {
            self.register_snapshot_shortcut(chord, window, cx);
        }
        cx.notify();
    }

    fn register_snapshot_shortcut(
        &mut self,
        chord: Shortcut,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.snapshots.preferences.registration = Registration::Off;
        let Some(key) = chord.argument() else { return };
        if chord.occupied(cx) {
            self.snapshots.preferences.registration =
                Registration::Failed(chord, Failure::ShortcutInUse);
            return;
        }
        let (watch, events) = match Watch::listen(key, cx) {
            Ok(pair) => pair,
            Err(why) => {
                self.snapshots.preferences.registration = Registration::Failed(chord, why);
                return;
            }
        };
        let task = cx.spawn_in(window, async move |this, cx| {
            loop {
                let next = events.recv().await;
                let keep = this.update_in(cx, |s, w, cx| {
                    let Registration::Listening {
                        chord: active,
                        ready,
                        ..
                    } = &mut s.snapshots.preferences.registration
                    else {
                        return false;
                    };
                    if *active != chord {
                        return false;
                    }
                    match next {
                        Ok(Event::Registered) => *ready = true,
                        Ok(Event::Picker) if *ready => s.begin_snapshot(None, w, cx),
                        Ok(Event::Shortcut { key }) if *ready => s.begin_snapshot(Some(key), w, cx),
                        Ok(Event::Error { code }) if *ready => {
                            if s.snapshots.state.draft().is_none() {
                                s.snapshot_notice(code.message(), true, cx);
                                cx.activate(true);
                                w.activate_window();
                            }
                        }
                        event => {
                            let why = match event {
                                Ok(Event::Error { code }) => code,
                                _ => Failure::Helper,
                            };
                            s.snapshots.preferences.registration = Registration::Failed(chord, why);
                            cx.notify();
                            return false;
                        }
                    }
                    cx.notify();
                    true
                });
                if !matches!(keep, Ok(true)) {
                    break;
                }
            }
        });
        self.snapshots.preferences.registration = Registration::Listening {
            chord,
            ready: false,
            _watch: watch,
            _task: task,
        };
    }

    fn check_snapshot_access(&mut self, request: Request, cx: &mut Context<Self>) {
        let asking = matches!(request, Request::AskScreen | Request::AskText);
        let (cancel, response) = self.snapshots.bridge.start(request, cx);
        let task = cx.spawn(async move |this, cx| {
            let result = response.await;
            let _ = this.update(cx, |s, cx| {
                s.snapshots.preferences.access = match result {
                    Ok(Event::Access(_)) if asking => Permission::Unknown,
                    Ok(Event::Access(access)) => Permission::Ready(access),
                    Ok(_) => Permission::Failed(Failure::Invalid),
                    Err(why) => Permission::Failed(why),
                };
                cx.notify();
            });
        });
        self.snapshots.preferences.access = Permission::Checking {
            _cancel: cancel,
            _task: task,
        };
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Failure, Registration, Shortcut};
    use crate::shell::{NewThread, tests::setup};
    use gpui::{KeyBinding, TestAppContext};

    #[gpui::test]
    fn global_capture_never_claims_an_existing_local_shortcut(cx: &mut TestAppContext) {
        let (shell, w) = setup(cx);
        w.update(|window, cx| {
            let local = KeyBinding::load(
                "secondary-ctrl-alt-p",
                Box::new(NewThread),
                None,
                false,
                None,
                cx,
            )
            .unwrap();
            cx.bind_keys([local]);
            shell.update(cx, |s, cx| {
                s.register_snapshot_shortcut(Shortcut::P, window, cx);
                assert!(matches!(
                    s.snapshots.preferences.registration,
                    Registration::Failed(Shortcut::P, Failure::ShortcutInUse)
                ));
                assert_eq!(s.snapshot_shortcut(), None);
            });
        });
    }
}
