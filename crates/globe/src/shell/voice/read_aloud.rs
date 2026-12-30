//! One reader for all conversation windows. A mounted transcript owns playback,
//! even though its chat entity can outlive the window by many hours.
use super::{PauseReadAloud, Shell, ToggleReadAloud, helper::VoiceProcess};
use crate::{
    chat::Chat,
    live::{ConnectedTranscript, Live},
    press::Subject,
    shell::settings::Panel,
};
use globe_core::session::BlockId;
use gpui::{prelude::*, *};
use script::Script;
use serde::{Deserialize, Serialize};
use std::ops::Range;

mod script;
mod settings;
#[cfg(test)]
mod tests;
mod view;

pub(super) use settings::Options;
pub(crate) use view::{Row, Visible, player, scroll_away};

const UNAVAILABLE: &str = "Choose an installed system voice in Settings → Voice.";
const FAILED: &str = "Couldn’t read aloud. Open the packaged Globe ADE app and try again.";
const PREVIEW: &str = "Here’s how your replies will sound on this Mac.";

#[derive(Clone, Hash, PartialEq, Eq)]
pub(crate) enum Reply {
    Local(WeakEntity<Live>, BlockId),
    Linked(WeakEntity<ConnectedTranscript>, String, String),
    Preview,
}

impl Subject for Reply {}

impl Reply {
    fn owner(&self) -> Option<EntityId> {
        match self {
            Self::Local(view, _) => Some(view.entity_id()),
            Self::Linked(view, ..) => Some(view.entity_id()),
            Self::Preview => None,
        }
    }

    fn source(&self, cx: &App) -> Option<(String, Option<Entity<Visible>>)> {
        let (text, mounted) = match self {
            Self::Local(view, block) => view.upgrade()?.read(cx).reading_text(*block)?,
            Self::Linked(view, thread, id) => view.upgrade()?.read(cx).reading_text(thread, id)?,
            Self::Preview => return Some((PREVIEW.into(), None)),
        };
        Some((text, Some(mounted)))
    }

    fn refresh(&self, cx: &mut Context<Shell>) {
        if let Some(owner) = self.owner() {
            App::notify(cx, owner);
        } else {
            cx.notify();
        }
    }

    fn reveal(&self, offset: usize, cx: &mut App) {
        match self {
            Self::Local(view, block) => {
                let _ = view.update(cx, |live, cx| live.show_reading_word(*block, offset, cx));
            }
            Self::Linked(view, thread, id) => {
                let _ = view.update(cx, |live, cx| {
                    live.show_reading_word(thread, id, offset, cx)
                });
            }
            Self::Preview => {}
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
enum Event {
    Started,
    Word { start: usize, end: usize },
    Paused,
    Resumed,
    Finished,
    Unavailable,
    Failed,
}

#[derive(Serialize)]
struct Request<'a> {
    text: &'a str,
    speed: u16,
    voice: Option<&'a str>,
}

#[cfg(test)]
struct Fixture {
    sent: async_channel::Sender<String>,
    events: async_channel::Receiver<Event>,
}

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Starting,
    Playing,
    Pausing,
    Paused,
    Resuming,
}

enum Playback {
    Preparing,
    Active(VoiceProcess, Phase),
    Error(&'static str),
}

struct Session {
    reply: Reply,
    span: Range<usize>,
    word: Option<Range<usize>>,
    follow: bool,
    playback: Playback,
    speed: u16,
    _events: Task<()>,
    _visible: Option<Subscription>,
}

#[derive(Default)]
pub(super) struct Reader {
    session: Option<Session>,
    serial: usize,
    catalog: settings::Catalog,
    filter: Option<Entity<gpui_component::input::InputState>>,
    #[cfg(test)]
    fixture: Option<Fixture>,
}

struct Controller(WeakEntity<Shell>);
impl Global for Controller {}

fn controller(cx: &App) -> Option<Entity<Shell>> {
    cx.try_global::<Controller>()?.0.upgrade()
}

impl Reader {
    fn open(
        &mut self,
        request: Request<'_>,
        cx: &App,
    ) -> Option<(VoiceProcess, async_channel::Receiver<Event>)> {
        #[cfg(test)]
        if let Some(Fixture { sent, events }) = self.fixture.take() {
            sent.try_send(request.text.to_owned()).ok()?;
            return Some((VoiceProcess::Player(sent), events));
        }
        if cfg!(test) || cx.background_executor().is_test() {
            return None;
        }
        let mut data = serde_json::to_vec(&request).ok()?;
        data.push(b'\n');
        VoiceProcess::launch("read", Some(data), 32 << 20, |event| {
            matches!(event, Event::Finished | Event::Unavailable | Event::Failed)
        })
        .ok()
    }
}

impl Shell {
    pub(super) fn read_aloud_view(&mut self, root: Div, cx: &mut Context<Self>) -> Div {
        if controller(cx).as_ref() != Some(&cx.entity()) {
            cx.set_global(Controller(cx.weak_entity()));
        }
        if self.panel != Some(Panel::Voice) {
            self.voice.reader.filter = None;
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
        root.on_action(cx.listener(|s, _: &ToggleReadAloud, w, cx| s.toggle_read_aloud(w, cx)))
            .on_action(cx.listener(|s, _: &PauseReadAloud, _, cx| s.pause_read_aloud(cx)))
    }

    pub(in crate::shell) fn toggle_read_aloud(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.voice.reader.session.is_some() {
            return self.end_reading(cx);
        }
        if self.panel.is_some() || self.welcome.is_some() || self.overlaid() {
            return;
        }
        let reply = if let Some(server) = self.server_view() {
            server.read(cx).latest_readable_reply(cx)
        } else {
            self.chat_in_front(w, cx).and_then(|chat| latest(&chat, cx))
        };
        if let Some(reply) = reply {
            self.start_reading(reply, None, cx);
        }
    }

    pub(in crate::shell) fn pause_read_aloud(&mut self, cx: &mut Context<Self>) {
        let Some(session) = self.voice.reader.session.as_mut() else {
            return;
        };
        let Playback::Active(speaker, phase) = &mut session.playback else {
            return;
        };
        let command: &[u8] = match phase {
            Phase::Playing => {
                *phase = Phase::Pausing;
                b"pause\n"
            }
            Phase::Paused if session.speed != self.voice.preferences.reading().speed() => {
                return self.restart_reading(cx);
            }
            Phase::Paused => {
                *phase = Phase::Resuming;
                b"resume\n"
            }
            _ => return,
        };
        if speaker.write(command).is_err() {
            session.playback = Playback::Error(FAILED);
        }
        session.reply.refresh(cx);
    }

    pub(super) fn end_reading(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.voice.reader.session.take() {
            session.reply.refresh(cx);
        }
    }

    fn restart_reading(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &self.voice.reader.session else {
            return;
        };
        let start = session
            .word
            .as_ref()
            .map_or(session.span.start, |word| word.start);
        let follow = session.follow;
        self.start_reading(session.reply.clone(), Some(start..session.span.end), cx);
        if let Some(restarted) = &mut self.voice.reader.session {
            restarted.follow = follow;
        }
    }

    fn start_reading(
        &mut self,
        reply: Reply,
        selection: Option<Range<usize>>,
        cx: &mut Context<Self>,
    ) {
        if !self.voice.preferences.loaded() {
            return;
        }
        let Some((source, mounted)) = reply.source(cx) else {
            return;
        };
        let mut span = selection.unwrap_or(0..source.len());
        span.end = span.end.min(source.len());
        self.end_reading(cx);
        if matches!(self.voice.state, super::State::Active(_)) {
            self.end_voice(None, cx);
        }
        let options = self.voice.preferences.reading().clone();
        let reader = &mut self.voice.reader;
        reader.serial += 1;
        let serial = reader.serial;
        let visible = mounted.map(|owner| {
            cx.observe_release(&owner, move |shell, _, cx| {
                if shell.voice.reader.serial == serial {
                    shell.end_reading(cx);
                }
            })
        });
        let speed = options.speed();
        let passage = span.clone();
        let prepare = cx
            .background_spawn(async move { Script::prepare(&source, options.skip_code, passage) });
        let events = cx.spawn(async move |this, cx| {
            let prepared = prepare.await;
            let opened = this.update(cx, |shell, cx| {
                let reader = &mut shell.voice.reader;
                if reader.serial != serial || reader.session.is_none() {
                    return None;
                }
                let started = prepared.and_then(|script| {
                    let request = Request {
                        text: &script.text,
                        speed,
                        voice: options.voice.as_deref(),
                    };
                    let (process, events) = reader.open(request, cx).ok_or(FAILED)?;
                    Ok((script, process, events))
                });
                let session = reader.session.as_mut()?;
                match started {
                    Ok((script, process, events)) => {
                        session.playback = Playback::Active(process, Phase::Starting);
                        Some((script, events))
                    }
                    Err(message) => {
                        session.playback = Playback::Error(message);
                        session.reply.refresh(cx);
                        None
                    }
                }
            });
            let Ok(Some((script, events))) = opened else {
                return;
            };
            loop {
                let event = events.recv().await.unwrap_or(Event::Failed);
                let running = this.update(cx, |shell, cx| {
                    if shell.voice.reader.serial != serial {
                        return false;
                    }
                    shell.reading_event(event, &script, cx)
                });
                if !matches!(running, Ok(true)) {
                    break;
                }
            }
        });
        reply.refresh(cx);
        reader.session = Some(Session {
            reply,
            span,
            word: None,
            follow: true,
            playback: Playback::Preparing,
            speed,
            _events: events,
            _visible: visible,
        });
    }

    fn reading_event(&mut self, event: Event, script: &Script, cx: &mut Context<Self>) -> bool {
        let Some(session) = &mut self.voice.reader.session else {
            return false;
        };
        let Playback::Active(_, phase) = &mut session.playback else {
            return false;
        };
        match event {
            Event::Started => *phase = Phase::Playing,
            Event::Paused => *phase = Phase::Paused,
            Event::Resumed => *phase = Phase::Playing,
            Event::Word { start, end } => {
                let Some(word) = script.source_range(start..end) else {
                    return true;
                };
                if session.follow {
                    session.reply.reveal(word.start, cx);
                }
                session.word = Some(word);
            }
            Event::Finished => {
                self.end_reading(cx);
                return false;
            }
            Event::Unavailable => session.playback = Playback::Error(UNAVAILABLE),
            Event::Failed => session.playback = Playback::Error(FAILED),
        }
        session.reply.refresh(cx);
        matches!(session.playback, Playback::Active(..))
    }
}

fn latest(chat: &Entity<Chat>, cx: &App) -> Option<Reply> {
    let live = chat.read(cx).read_aloud_live()?;
    live.read(cx).latest_readable_reply(live.downgrade())
}

pub(crate) fn popout_read_aloud(root: Div, chat: &Entity<Chat>) -> Div {
    let chat = chat.downgrade();
    root.on_action(move |_: &ToggleReadAloud, _, cx| {
        if let Some(shell) = controller(cx) {
            shell.update(cx, |s, cx| {
                if s.voice.reader.session.is_some() {
                    s.end_reading(cx);
                } else if let Some(reply) = chat.upgrade().and_then(|chat| latest(&chat, cx)) {
                    s.start_reading(reply, None, cx);
                }
            });
        }
    })
    .on_action(|_: &PauseReadAloud, _, cx| {
        if let Some(shell) = controller(cx) {
            shell.update(cx, Shell::pause_read_aloud);
        }
    })
}
