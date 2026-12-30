//! One on-device recording belongs to the draft that started it. Only a
//! finished transcript crosses into the editor, as one undoable edit.
use super::{Shell, shortcuts};
use crate::{
    glyph,
    press::Serial,
    ui::{self, button},
};
use gpui::{prelude::*, *};
use gpui_component::input::{Escape, TextareaState};
use helper::{Event, Failure, VoiceProcess as Recorder};
use preferences::{Preferences, Shortcut};
use std::{
    ops::Range,
    time::{Duration, Instant},
};

mod draft;
mod helper;
mod preferences;
pub(crate) mod read_aloud;
pub(crate) use read_aloud::popout_read_aloud;

actions!(globe, [ToggleVoice, ToggleReadAloud, PauseReadAloud]);

const LEFT_DRAFT: &str = "Dictation cancelled when you left the draft.";

pub(super) type RemoteDraft = (String, (&'static str, String), Entity<TextareaState>);

#[derive(PartialEq)]
enum Owner {
    Local(EntityId),
    Remote(String, (&'static str, String)),
}

#[derive(PartialEq)]
struct Target {
    owner: Owner,
    field: Entity<TextareaState>,
}

#[derive(Clone, Copy)]
enum Phase {
    Starting,
    Microphone,
    Speech,
    Recording(Instant),
    Finishing(Instant),
}

#[derive(Clone, Copy)]
enum Press {
    Up,
    Down(Instant),
    StopWhenReady,
}

struct Session {
    target: Target,
    text: SharedString,
    selection: Range<usize>,
    phase: Phase,
    press: Press,
    recorder: Recorder,
    _events: Task<()>,
    _clock: Task<()>,
    _blur: Subscription,
}

#[derive(Default)]
enum State {
    #[default]
    Idle,
    Active(Box<Session>),
    Error(&'static str),
}

#[derive(Default)]
pub(super) struct Voice {
    state: State,
    reader: read_aloud::Reader,
    serial: usize,
    preferences: Preferences,
    #[cfg(test)]
    fixture: Option<async_channel::Receiver<Event>>,
}

impl Voice {
    fn listen(&mut self, cx: &App) -> Option<(Recorder, async_channel::Receiver<Event>)> {
        #[cfg(test)]
        if let Some(events) = self.fixture.take() {
            return Some((Recorder::Fixture, events));
        }
        // A packaged test build must never open the microphone or ask for permission.
        if cfg!(test) || cx.background_executor().is_test() {
            return None;
        }
        Recorder::start(self.preferences.options()).ok()
    }
}

// The local and connected composers draw the same button. Neither gets
// access to a transcript, microphone settings or the recorder.
#[derive(Clone, Copy, PartialEq)]
enum Control {
    Off,
    Start,
    Stop(EntityId, Serial),
    Cancel(EntityId, Serial),
}

impl Global for Control {}

pub(crate) fn microphone(field: Option<&Entity<TextareaState>>, cx: &App) -> Option<ui::Button> {
    let field = field?;
    let id = field.entity_id();
    let (label, icon, serial) = match cx
        .try_global::<Control>()
        .copied()
        .unwrap_or(Control::Start)
    {
        Control::Start => ("Start dictation", glyph::MICROPHONE, None),
        Control::Stop(owner, serial) if owner == id => ("Stop dictation", glyph::BOX, Some(serial)),
        Control::Cancel(owner, serial) if owner == id => {
            ("Cancel dictation", glyph::CLOSE, Some(serial))
        }
        _ => return None,
    };
    let focus = field.focus_handle(cx);
    let tip = format!("{label}  {}", shortcuts::label(&ToggleVoice, cx));
    Some(
        button("voice-microphone", label)
            .quiet()
            .icon(icon)
            .tip(tip)
            .when(serial.is_some(), |s| s.danger())
            .acts_on((id, (label, serial)))
            .on_click(move |_, window, cx| {
                focus.focus(window, cx);
                window.dispatch_action(Box::new(ToggleVoice), cx);
            }),
    )
}

impl Shell {
    pub(super) fn voice_view(
        &mut self,
        root: Div,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        self.prepare_voice(cx);
        self.load_reading_voices(cx);
        let root = self.read_aloud_view(root, cx);
        if let State::Active(session) = &self.voice.state
            && self.voice_target(window, cx).as_ref() != Some(&session.target)
        {
            self.end_voice(Some(LEFT_DRAFT), cx);
        }
        let root = root
            .on_action(cx.listener(|shell, _: &ToggleVoice, w, cx| {
                if !shell.voice.preferences.enabled() {
                    cx.propagate();
                    return;
                }
                let keys = w.modifiers();
                let keyboard = shortcuts::modifiers_match(&ToggleVoice, &keys, cx);
                if keyboard
                    && let State::Active(session) = &shell.voice.state
                    && (!matches!(session.press, Press::Up)
                        || !matches!(session.phase, Phase::Recording(_)))
                {
                    return;
                }
                let starting = keyboard && !matches!(shell.voice.state, State::Active(_));
                shell.toggle_voice(w, cx);
                if starting && let State::Active(session) = &mut shell.voice.state {
                    session.press = Press::Down(Instant::now());
                }
            }))
            .capture_key_up(cx.listener(|shell, key: &KeyUpEvent, w, cx| {
                if shortcuts::key_matches(&ToggleVoice, &key.keystroke.key, cx) {
                    shell.release_voice(w, cx);
                }
            }))
            .on_modifiers_changed(cx.listener(|shell, keys: &ModifiersChangedEvent, w, cx| {
                if !shortcuts::modifiers_match(&ToggleVoice, &keys.modifiers, cx) {
                    shell.release_voice(w, cx);
                }
            }));
        let (message, role, stop) = match &self.voice.state {
            State::Idle => return root,
            State::Error(reason) => (reason.to_string(), Role::Alert, false),
            State::Active(session) => {
                let label = match session.phase {
                    Phase::Starting => "Starting dictation…".into(),
                    Phase::Microphone => "Waiting for microphone access…".into(),
                    Phase::Speech => "Waiting for speech recognition access…".into(),
                    Phase::Recording(at) => {
                        let seconds = at.elapsed().as_secs();
                        format!(
                            "Recording on this Mac · {}:{:02}",
                            seconds / 60,
                            seconds % 60
                        )
                    }
                    Phase::Finishing(_) => "Transcribing on this Mac…".into(),
                };
                (
                    label,
                    Role::Status,
                    matches!(session.phase, Phase::Recording(_)),
                )
            }
        };
        let serial = Serial(self.voice.serial);
        let failed = matches!(self.voice.state, State::Error(_));
        let dismiss = if failed { "Dismiss" } else { "Cancel" };
        let status = ui::said("voice-status", role, &message)
            .debug_selector(|| "voice-status".into())
            .absolute()
            .top(px(50.))
            .right(px(16.))
            .max_w((window.viewport_size().width - px(32.)).clamp(px(240.), px(440.)))
            .flex()
            .items_center()
            .gap(px(8.))
            .p(px(8.))
            .pl(px(12.))
            .rounded(px(12.))
            .border_1()
            .border_color(ui::BORDER)
            .bg(ui::RAISED)
            .shadow_md()
            .when(stop, |s| {
                s.child(
                    div()
                        .flex_shrink_0()
                        .size(px(9.))
                        .rounded_full()
                        .bg(ui::WARNING),
                )
            })
            .child(
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(ui::pt(13.))
                    .text_color(if failed { ui::WARNING } else { ui::STRONG })
                    .child(message),
            )
            .when(stop, |s| {
                s.child(
                    button("voice-stop", "Stop")
                        .small()
                        .main()
                        .acts_on(serial)
                        .on_click(cx.listener(|shell, _, w, cx| shell.toggle_voice(w, cx))),
                )
            })
            .child(
                button("voice-cancel", dismiss)
                    .small()
                    .quiet()
                    .tip(format!("{dismiss}  Esc"))
                    .acts_on((serial, dismiss))
                    .on_click(cx.listener(|shell, _, _, cx| shell.end_voice(None, cx))),
            );
        root.capture_action(cx.listener(|shell, _: &Escape, _, cx| {
            shell.end_voice(None, cx);
            cx.stop_propagation();
        }))
        .capture_key_down(cx.listener(|shell, event: &KeyDownEvent, _, cx| {
            if event.keystroke.key == "escape" && !event.keystroke.modifiers.modified() {
                shell.end_voice(None, cx);
                cx.stop_propagation();
            }
        }))
        .child(status)
    }

    fn release_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let State::Active(session) = &mut self.voice.state else {
            return;
        };
        let Press::Down(pressed) = session.press else {
            return;
        };
        session.press = Press::Up;
        let hold = match self.voice.preferences.shortcut() {
            Shortcut::Hold => true,
            Shortcut::Toggle => false,
            Shortcut::Auto => pressed.elapsed() >= Duration::from_millis(300),
        };
        if hold {
            match session.phase {
                Phase::Starting | Phase::Microphone | Phase::Speech => {
                    session.press = Press::StopWhenReady
                }
                Phase::Recording(_) => self.toggle_voice(window, cx),
                Phase::Finishing(_) => {}
            }
        }
    }

    fn voice_target(&self, window: &Window, cx: &App) -> Option<Target> {
        if self.question.is_some() || self.overlaid() || self.importing.is_some() {
            return None;
        }
        let target = if let Some(server) = self.server_view() {
            let (environment, key, field): RemoteDraft = server.read(cx).voice_draft()?;
            Target {
                owner: Owner::Remote(environment, key),
                field,
            }
        } else {
            if self.panel.is_some() || self.welcome.is_some() || self.stash.is_some() {
                return None;
            }
            let chat = self.chat_in_front(window, cx)?;
            Target {
                owner: Owner::Local(chat.entity_id()),
                field: chat.read(cx).draft_field()?.clone(),
            }
        };
        (target.field.focus_handle(cx).is_focused(window) && target.field.read(cx).is_editable())
            .then_some(target)
    }

    fn voice_changed(&self, cx: &mut Context<Self>) {
        let control = match &self.voice.state {
            State::Active(session) => {
                let owner = session.target.field.entity_id();
                let serial = Serial(self.voice.serial);
                match session.phase {
                    Phase::Recording(_) => Control::Stop(owner, serial),
                    _ => Control::Cancel(owner, serial),
                }
            }
            _ if self.voice.preferences.enabled() => Control::Start,
            _ => Control::Off,
        };
        if cx.try_global::<Control>() != Some(&control) {
            cx.set_global(control);
            cx.refresh_windows();
        }
        cx.notify();
    }

    fn end_voice(&mut self, reason: Option<&'static str>, cx: &mut Context<Self>) {
        self.voice.state = reason.map_or(State::Idle, State::Error);
        self.voice_changed(cx);
    }

    pub(super) fn toggle_voice(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let State::Active(session) = &mut self.voice.state {
            if matches!(session.phase, Phase::Recording(_)) {
                if session.recorder.stop().is_err() {
                    return self.end_voice(Some(Failure::Helper.message()), cx);
                }
                session.phase = Phase::Finishing(Instant::now());
                self.voice_changed(cx);
            } else {
                self.end_voice(None, cx);
            }
            return;
        }
        if !self.voice.preferences.enabled() {
            return;
        }
        let Some(target) = self.voice_target(window, cx) else {
            return self.end_voice(Some("Focus a message draft to start dictation."), cx);
        };
        let input = target.field.read(cx);
        if input.is_composing() {
            return self.end_voice(Some("Finish entering text before starting dictation."), cx);
        }
        let text = input.value();
        let selection = input.selected_range();
        self.end_reading(cx);
        let Some((recorder, events)) = self.voice.listen(cx) else {
            return self.end_voice(Some(Failure::Helper.message()), cx);
        };
        self.voice.serial += 1;
        let serial = self.voice.serial;
        let blur = cx.on_blur(
            &target.field.focus_handle(cx),
            window,
            move |shell, _, cx| {
                if shell.voice.serial == serial && matches!(shell.voice.state, State::Active(_)) {
                    shell.end_voice(Some(LEFT_DRAFT), cx);
                }
            },
        );
        let reader = cx.spawn_in(window, async move |this, cx| {
            loop {
                let event = events.recv().await.unwrap_or(Event::Error {
                    code: Failure::Helper,
                });
                let running = this.update_in(cx, |shell, w, cx| {
                    if shell.voice.serial != serial {
                        return false;
                    }
                    shell.voice_event(event, w, cx);
                    matches!(shell.voice.state, State::Active(_))
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        });
        let started = Instant::now();
        let clock = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let running = this.update_in(cx, |shell, w, cx| {
                    let State::Active(session) = &shell.voice.state else {
                        return false;
                    };
                    if shell.voice.serial != serial {
                        return false;
                    }
                    // Permission dialogs can briefly take window activation during startup.
                    let background = !w.is_window_active()
                        && matches!(session.phase, Phase::Recording(_) | Phase::Finishing(_));
                    if background || shell.voice_target(w, cx).as_ref() != Some(&session.target) {
                        shell.end_voice(Some(LEFT_DRAFT), cx);
                        return false;
                    }
                    match session.phase {
                        Phase::Recording(at) if at.elapsed().as_secs() >= 300 => {
                            shell.toggle_voice(w, cx)
                        }
                        Phase::Recording(_) => cx.notify(),
                        Phase::Finishing(at) if at.elapsed().as_secs() < 20 => {}
                        Phase::Starting | Phase::Microphone | Phase::Speech
                            if started.elapsed().as_secs() < 120 => {}
                        _ => {
                            shell.end_voice(Some(Failure::Timeout.message()), cx);
                            return false;
                        }
                    }
                    true
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        });
        self.voice.state = State::Active(Box::new(Session {
            target,
            text,
            selection,
            phase: Phase::Starting,
            press: Press::Up,
            recorder,
            _events: reader,
            _clock: clock,
            _blur: blur,
        }));
        self.voice_changed(cx);
    }

    fn voice_event(&mut self, event: Event, window: &mut Window, cx: &mut Context<Self>) {
        let target = self.voice_target(window, cx);
        let State::Active(session) = &mut self.voice.state else {
            return;
        };
        if target.as_ref() != Some(&session.target) {
            return self.end_voice(Some(LEFT_DRAFT), cx);
        }
        match (session.phase, event) {
            (Phase::Starting, Event::RequestingMicrophone) => session.phase = Phase::Microphone,
            (Phase::Starting | Phase::Microphone, Event::RequestingSpeech) => {
                session.phase = Phase::Speech
            }
            (Phase::Starting | Phase::Microphone | Phase::Speech, Event::Recording) => {
                session.phase = Phase::Recording(Instant::now());
                if matches!(session.press, Press::StopWhenReady) {
                    return self.toggle_voice(window, cx);
                }
            }
            (Phase::Recording(_) | Phase::Finishing(_), Event::Stopping) => {
                session.phase = Phase::Finishing(Instant::now())
            }
            (_, Event::Cancelled) => return self.end_voice(None, cx),
            (_, Event::Error { code }) => return self.end_voice(Some(code.message()), cx),
            (Phase::Finishing(_), Event::Transcript { text, language }) => {
                if !window.is_window_active() {
                    return self.end_voice(Some(LEFT_DRAFT), cx);
                }
                let field = session.target.field.read(cx);
                if field.is_composing() {
                    return self.end_voice(
                        Some("Dictation cancelled to preserve the text you’re entering."),
                        cx,
                    );
                }
                let Some(edit) = draft::edit(
                    &session.text,
                    session.selection.clone(),
                    &field.value(),
                    field.selected_range(),
                    &text,
                    &language,
                ) else {
                    return self.end_voice(Some(Failure::NoSpeech.message()), cx);
                };
                session.target.field.update(cx, |field, cx| {
                    let reversed = field.is_selection_reversed();
                    field.set_selected_range(edit.replace, cx);
                    field.replace(edit.insert, window, cx);
                    field.set_selected_range_with_direction(edit.selection, reversed, cx);
                });
                return self.end_voice(None, cx);
            }
            _ => return self.end_voice(Some(Failure::Helper.message()), cx),
        }
        self.voice_changed(cx);
    }
}

#[cfg(test)]
mod tests {
    use super::{Event, Failure};
    use crate::shell::tests::{click, setup};
    use gpui::{TestAppContext, VisualTestContext};

    #[gpui::test]
    fn permission_denial_and_premature_transcripts_leave_the_draft_editable(
        cx: &mut TestAppContext,
    ) {
        let (shell, w) = setup(cx);
        w.simulate_input("First");
        for event in [
            Event::Error {
                code: Failure::MicrophoneDenied,
            },
            Event::Transcript {
                text: "unrequested".into(),
                language: "en-US".into(),
            },
        ] {
            let (send, events) = async_channel::bounded(2);
            shell.update(w, |s, _| s.voice.fixture = Some(events));
            assert!(send.try_send(Event::RequestingMicrophone).is_ok());
            assert!(send.try_send(event).is_ok());
            click(w, "voice-microphone");
            w.run_until_parked();
            assert!(w.debug_bounds("voice-status").is_some());
            assert!(w.debug_bounds("voice-stop").is_none());
            click(w, "voice-cancel");
            w.run_until_parked();
            assert!(w.debug_bounds("voice-status").is_none());
        }
        w.simulate_input(" draft");
        shell.read_with(w, |s, cx| {
            assert_eq!(
                s.open_now().upgrade().unwrap().read(cx).typed(cx),
                "First draft"
            );
        });
    }

    #[gpui::test]
    fn only_a_stopped_recording_edits_its_original_draft(cx: &mut TestAppContext) {
        let (shell, w) = setup(cx);
        let original = shell.read_with(w, |s, _| s.open_now().upgrade().unwrap());
        let ready = |w: &mut VisualTestContext| {
            let (send, receive) = async_channel::bounded(4);
            shell.update(w, |s, _| s.voice.fixture = Some(receive));
            assert!(send.try_send(Event::Recording).is_ok());
            send
        };
        w.simulate_input("Review ");
        let send = ready(w);
        click(w, "voice-microphone");
        w.run_until_parked();
        w.simulate_input("the diff");
        click(w, "voice-stop");
        assert!(
            send.try_send(Event::Transcript {
                text: "for regressions".into(),
                language: "en-US".into(),
            })
            .is_ok()
        );
        w.run_until_parked();
        let typed = |w: &VisualTestContext| original.read_with(w, |chat, cx| chat.typed(cx));
        assert_eq!(typed(w), "Review the diff for regressions");
        shell.read_with(w, |s, cx| {
            let thread = s.engine.thread(original.read(cx).id()).unwrap();
            assert!(thread.record().session.turns().is_empty());
        });
        w.simulate_keystrokes("secondary-z");
        assert_eq!(typed(w), "Review the diff");
        for leave in ["escape", "secondary-n"] {
            let send = ready(w);
            w.simulate_keystrokes("secondary-shift-d");
            w.run_until_parked();
            assert!(w.debug_bounds("voice-stop").is_some());
            w.simulate_keystrokes(leave);
            w.run_until_parked();
            let _ = send.try_send(Event::Stopping);
            let _ = send.try_send(Event::Transcript {
                text: "stale".into(),
                language: "en-US".into(),
            });
            w.run_until_parked();
            assert_eq!(typed(w), "Review the diff");
        }
        shell.read_with(w, |s, cx| {
            assert_eq!(s.open_now().upgrade().unwrap().read(cx).typed(cx), "")
        });
    }
}
