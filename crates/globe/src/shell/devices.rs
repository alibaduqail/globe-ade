//! The local desktop owns the SDK handles. Opening this panel never probes a
//! device, and closing it drops every in-flight capture and its last texture.
mod access;
mod agent;
mod live;
mod pairing;
mod pool;
mod service;
mod simlock;
#[cfg(test)]
mod tests;
mod view;

use super::{Panel, Shell};
use crate::{open, pictures};
use globe_engine::engine::space_id;
use gpui::{prelude::*, *};
use gpui_component::input::InputState;
use service::{Action, Device, Listing, Recording, Service, State, Target};
use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Devices {
    choices: HashMap<String, Device>,
    session: Option<Session>,
    pairing: Option<pairing::Pairing>,
    /// Leases outlive the panel, so this is not part of its session.
    pool: pool::Pool,
}

struct Session {
    project: String,
    thread: Option<EntityId>,
    text: Entity<InputState>,
    service: Option<Service>,
    listing: Listing,
    access: Option<access::Access>,
    request: Option<agent::Pending>,
    job: Option<Job>,
    movie: Option<Movie>,
    screen: Option<Screen>,
    /// A leased device's screenshot, with its lease. Kept apart from `screen`
    /// so that it never takes input meant for a local device.
    pool_shot: Option<(simlock::LeaseKey, Screen)>,
    /// The leased device being watched. It ends with the panel.
    live: Option<live::Live>,
    drag: Option<Drag>,
    confirming: bool,
    message: Option<Result<String, &'static str>>,
}

struct Screen {
    png: Vec<u8>,
    size: (u32, u32),
    image: Arc<RenderImage>,
}

struct Drag {
    start: (u32, u32),
    size: (u32, u32),
    at: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Scan,
    Command,
    Snapshot,
    Live,
}

struct Job {
    phase: Phase,
    cancel: Arc<AtomicBool>,
    _task: Task<()>,
}

impl Drop for Job {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

struct Movie {
    recording: Arc<Recording>,
    _task: Task<()>,
}

impl Drop for Movie {
    fn drop(&mut self) {
        self.recording.cancel()
    }
}

impl Session {
    fn phase(&self) -> Option<Phase> {
        self.job.as_ref().map(|job| job.phase)
    }
    fn busy(&self) -> bool {
        matches!(self.phase(), Some(Phase::Scan | Phase::Command))
    }
    fn clear_screen(&mut self, cx: &mut App) {
        self.drag = None;
        if let Some(screen) = self.screen.take() {
            cx.drop_image(screen.image, None);
        }
    }
}

impl Devices {
    fn selected(&self) -> Option<&Target> {
        let session = self.session.as_ref()?;
        let device = self.choices.get(&session.project)?;
        session.listing.targets.iter().find(|t| &t.device == device)
    }

    fn select(&mut self, id: &Device, window: &mut Window, cx: &mut App) {
        let Some(session) = &mut self.session else {
            return;
        };
        if session.busy()
            || session.movie.is_some()
            || !session.listing.targets.iter().any(|t| &t.device == id)
        {
            return;
        }
        session.job = None;
        session.clear_screen(cx);
        session.confirming = false;
        session.message = None;
        session
            .text
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.choices.insert(session.project.clone(), id.clone());
    }
}

impl Shell {
    pub(super) fn open_devices(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close_devices(cx);
        if self.server_view().is_some() || self.welcome.is_some() {
            return;
        }
        let Some(space) = self.spaces.get(self.active) else {
            return;
        };
        let project = space_id(&space.project.root);
        let thread = space
            .threads
            .get(space.selected)
            .and_then(|_| self.chat_in_front(window, cx))
            .map(|c| c.entity_id());
        let text = cx.new(|cx| InputState::new(window, cx).placeholder("Text for Android"));
        self.devices.session = Some(Session {
            project,
            thread,
            text,
            service: None,
            listing: Listing::default(),
            access: None,
            request: None,
            job: None,
            movie: None,
            screen: None,
            pool_shot: None,
            live: None,
            drag: None,
            confirming: false,
            message: None,
        });
    }

    pub(super) fn close_devices(&mut self, cx: &mut App) {
        self.resolve_pairing(Err("Pairing cancelled."));
        self.finish_device(Err("The Devices panel closed."), cx);
        if let Some(mut session) = self.devices.session.take() {
            session.job = None;
            session.movie = None;
            session.clear_screen(cx);
            session.clear_pool_shot(cx);
            session.end_live(cx);
        }
    }

    fn device_origin(&self, thread: &str, cx: &App) -> Option<String> {
        if self.welcome.is_some()
            || self.server_view().is_some()
            || self.overlaid()
            || self.question.is_some()
            || self.finder.is_some()
            || self.thread_menu.is_some()
            || self.panel.is_some_and(|p| p != Panel::Devices)
            || self.profile.is_some()
        {
            return None;
        }
        let space = self.spaces.get(self.active)?;
        let chat = space.threads.get(space.selected)?;
        (space.page == super::Page::Chat && !self.popped(chat) && chat.read(cx).id() == thread)
            .then(|| space_id(&space.project.root))
    }

    fn scan_devices(&mut self, cx: &mut Context<Self>) {
        let Some(session) = &mut self.devices.session else {
            return;
        };
        if session.busy() || session.movie.is_some() || session.request.is_some() {
            return;
        }
        session.job = None;
        session.clear_screen(cx);
        session.confirming = false;
        session.message = None;
        let service = session.service.clone();
        let roots = self
            .spaces
            .iter()
            .map(|space| space.project.root.clone())
            .collect::<Vec<_>>();
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let task = cx.spawn(async move |this, cx| {
            let (service, listing) = cx
                .background_spawn(async move {
                    let service = service.unwrap_or_else(|| Service::locate(&roots));
                    let listing = service.discover(&stop);
                    (service, listing)
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                if let Some(state) = &mut shell.devices.session {
                    state.job = None;
                    state.service = Some(service);
                    if let Some(access) = &mut state.access {
                        access.refresh(&listing);
                    }
                    state.listing = listing;
                    cx.notify();
                }
            });
        });
        session.job = Some(Job {
            phase: Phase::Scan,
            cancel,
            _task: task,
        });
        cx.notify();
    }

    fn capture_device(&mut self, live: bool, cx: &mut Context<Self>) {
        let Some(target) = self
            .devices
            .selected()
            .filter(|t| t.state == State::Running)
        else {
            return;
        };
        let id = target.device.clone();
        let Some(state) = &mut self.devices.session else {
            return;
        };
        if state.busy() || state.request.is_some() {
            return;
        }
        let Some(service) = state.service.clone() else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let task = cx.spawn(async move |this, cx| {
            loop {
                let device = id.clone();
                let sdk = service.clone();
                let flag = stop.clone();
                let result = cx
                    .background_spawn(async move {
                        sdk.frame(&device, &flag).map(|frame| Screen {
                            png: frame.png,
                            size: frame.size,
                            image: pictures::drawn(frame.preview),
                        })
                    })
                    .await;
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let again = this.update(cx, |shell, cx| {
                    let Some(state) = &mut shell.devices.session else {
                        return false;
                    };
                    let repeat = live && result.is_ok() && shell.panel == Some(Panel::Devices);
                    match result {
                        Ok(frame) => {
                            if let Some(old) = state.screen.replace(frame) {
                                cx.drop_image(old.image, None);
                            }
                        }
                        Err(error) => state.message = Some(Err(error)),
                    }
                    if !repeat {
                        state.job = None;
                    }
                    cx.notify();
                    repeat
                });
                if !again.unwrap_or(false) {
                    return;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(850))
                    .await;
            }
        });
        state.message = None;
        state.job = Some(Job {
            phase: if live { Phase::Live } else { Phase::Snapshot },
            cancel,
            _task: task,
        });
        cx.notify();
    }

    fn device_action(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self.devices.selected() else {
            return;
        };
        let required = if matches!(action, Action::Start) {
            State::Stopped
        } else {
            State::Running
        };
        if target.state != required {
            return;
        }
        let device = target.device.clone();
        let Some(state) = &mut self.devices.session else {
            return;
        };
        let Some(service) = state.service.clone() else {
            return;
        };
        let lifecycle = matches!(action, Action::Start | Action::ShutDown);
        if state.busy()
            || state.request.is_some()
            || (lifecycle && state.movie.is_some())
            || (matches!(action, Action::ShutDown) && !state.confirming)
        {
            return;
        }
        state.confirming = false;
        let live = state.phase() == Some(Phase::Live);
        let refresh = state.screen.is_some() || live;
        let typed = matches!(&action, Action::Text(_));
        state.job = None;
        state.message = None;
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move { service.act(&device, &action, &stop) })
                .await;
            let _ = this.update_in(cx, |shell, w, cx| {
                let Some(state) = &mut shell.devices.session else {
                    return;
                };
                state.job = None;
                if let Err(error) = result {
                    state.message = Some(Err(error));
                } else if lifecycle {
                    state.clear_screen(cx);
                    state.access = None;
                    state.listing.targets.clear();
                    state.message = Some(Ok(
                        "Request sent. Refresh to see which devices are running.".into(),
                    ));
                } else {
                    if typed {
                        state
                            .text
                            .update(cx, |input, cx| input.set_value("", w, cx));
                    }
                    if refresh {
                        shell.capture_device(live, cx);
                    }
                }
                cx.notify();
            });
        });
        state.job = Some(Job {
            phase: Phase::Command,
            cancel,
            _task: task,
        });
        cx.notify();
    }

    fn record_device(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self
            .devices
            .selected()
            .filter(|t| t.state == State::Running)
        else {
            return;
        };
        let device = target.device.clone();
        let Some(state) = &mut self.devices.session else {
            return;
        };
        if state.busy() || state.movie.is_some() || state.request.is_some() {
            return;
        }
        let Some(service) = state.service.clone() else {
            return;
        };
        state.message = None;
        state.confirming = false;
        let recording = Arc::new(Recording::default());
        let active = recording.clone();
        let expected = recording.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let path = dirs::download_dir()
                        .filter(|p| p.is_dir())
                        .ok_or("Your Downloads folder is unavailable.")?;
                    service.record(&device, &path, &active)
                })
                .await;
            let _ = this.update(cx, |shell, cx| {
                let Some(state) = &mut shell.devices.session else {
                    return;
                };
                if !state
                    .movie
                    .as_ref()
                    .is_some_and(|m| Arc::ptr_eq(&m.recording, &expected))
                {
                    return;
                }
                state.movie = None;
                state.message = Some(result.and_then(|video| video.save()).map(|path| {
                    let _ = open::start(open::Task::Show(path), cx);
                    "Recording saved in Downloads.".into()
                }));
                cx.notify();
            });
        });
        state.movie = Some(Movie {
            recording,
            _task: task,
        });
        cx.notify();
    }

    fn attach_device(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let png = self
            .devices
            .session
            .as_ref()
            .and_then(|state| state.screen.as_ref())
            .ok_or("Preview a screen first.")?
            .png
            .clone();
        self.attach_screenshot(png, window, cx)
    }

    fn attach_screenshot(
        &mut self,
        png: Vec<u8>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), &'static str> {
        let state = self
            .devices
            .session
            .as_ref()
            .ok_or("Open a local project first.")?;
        if state.movie.is_some() || state.request.is_some() {
            return Err("Finish or discard the recording first.");
        }
        let space = &self.spaces[self.active];
        let chat = space
            .threads
            .get(space.selected)
            .filter(|c| {
                Some(c.entity_id()) == state.thread
                    && state.project == space_id(&space.project.root)
            })
            .ok_or("Return to the local thread that opened this device.")?
            .clone();
        let draft = chat.read(cx).stash_draft(cx)?;
        if !pictures::room_for_image(&draft.pictures) {
            return Err("Remove an attachment from the draft first.");
        }
        self.close_settings(window, cx);
        chat.update(cx, |chat, cx| {
            chat.add_pictures(vec![pictures::Origin::Copied(png)], window, cx);
            chat.focus_draft(window, cx);
        });
        Ok(())
    }
}
