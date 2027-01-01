//! Watching a leased device: its live screen, and touches and keys sent to it.
//!
//! Only the owner starts a watch, and only one runs at a time. Closing Devices,
//! returning or losing the lease, a failure, or watching another lease ends it.
//! Ending it stops its processes and drops its input sender at once, so nothing
//! queued is sent: the socket only lifts keys still held down before it closes.
//! Every result carries the watch it belongs to, and one for an ended watch is
//! dropped.
//!
//! The screen comes from the lease's stream route through `curl`. An MJPEG
//! stream is drawn as it arrives. An H.264 stream needs `ffmpeg`, which turns it
//! into pictures. When neither works, the watch shows a screenshot every few
//! seconds and says why.
//!
//! A press on the screen is a touch, and a drag goes on past its edge until the
//! button comes up. After a press the screen has the keyboard, and keys go to
//! the device as a US keyboard's until the focus or the window goes elsewhere,
//! which lifts every key still down.
mod frames;
mod input;

use super::service::{Frame, sdk_command};
use super::simlock::{self, Denied, LeaseKey, Platform, Shared};
use super::{Session, Shell};
use crate::{
    pictures,
    ui::{self, button},
};
use frames::{Avc, Chunk, Codec, Demuxer, Pictures};
use globe_core::process;
use gpui::{prelude::*, *};
use gpui_component::input::{Input as TextField, InputState as TextState};
use image::DynamicImage;
use input::{Command, Orientation, Phase, Press, Screen, Stroke};
use rustix::process::{Pid, Signal, kill_process_group};
use std::{
    cell::Cell,
    io::{Read, Write},
    path::Path,
    process::{Child, ChildStdin},
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU8, Ordering},
        mpsc,
    },
    time::Duration,
};

/// Redraws at most this often, whatever the stream sends.
const FRAME: Duration = Duration::from_millis(16);
const STILL_PAUSE: Duration = Duration::from_secs(2);
/// A move shorter than this fraction of the screen is not sent.
const MOVE_STEP: f32 = 0.004;

const REFUSED: &str = "The Simlock gateway refused the agent token.";
const NOT_STREAMED: &str = "The pool does not stream this device's screen.";
const WORKER_OFF: &str = "Streaming is off on this device's worker.";
const STOPPED_EARLY: &str = "The live screen stopped.";
const NO_FFMPEG: &str = "Live H.264 video needs ffmpeg on this computer.";
const NO_DECODER: &str = "ffmpeg could not decode the live screen.";
const UNKNOWN_CODEC: &str = "The pool streams in a format Globe can't show.";
const LEASE_ENDED: &str = "Simlock ended the lease.";
/// Far more than any refusal Simlock writes.
const MOST_REFUSAL: usize = 16 << 10;

/// One attempt to watch one lease. The generation only grows, so a result from
/// an earlier watch of the same lease never counts as current.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Watch {
    pub lease: LeaseKey,
    generation: u64,
}

impl crate::press::Subject for Watch {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Stage {
    Connecting,
    Video,
    /// Screenshots every few seconds, and why there is no video.
    Stills(&'static str),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum InputState {
    Connecting,
    Ready,
    Off(&'static str),
}

/// What the watch's workers report to the panel.
#[derive(Debug)]
pub(super) enum Event {
    Video,
    /// A newer picture waits in `Latest`.
    Picture,
    Stills(&'static str),
    Input(InputState),
    /// The input socket described the screen.
    Screen(Screen),
    /// The watch cannot go on. The lease may still be held.
    Failed(&'static str),
    /// Simlock ended the lease.
    Gone(&'static str),
}

/// Stops the processes of one watch. A process leaves the list before it is
/// reaped, so an id the system has since given to another process is never signalled.
#[derive(Default)]
pub(super) struct Stopper {
    stopped: AtomicBool,
    decoder_ended: AtomicBool,
    leaders: Mutex<Vec<Pid>>,
}

impl Stopper {
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    pub fn flag(&self) -> &AtomicBool {
        &self.stopped
    }

    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.end_video();
    }

    /// The stream and decoder depend on one another. Ending just these two
    /// leaves the input socket and screenshot fallback running.
    fn end_video(&self) {
        let leaders = self.leaders.lock().unwrap_or_else(PoisonError::into_inner);
        for leader in leaders.iter() {
            let _ = kill_process_group(*leader, Signal::KILL);
        }
    }

    /// Takes charge of a child that leads its own process group. One that
    /// started after the watch stopped is ended at once.
    pub fn adopt(self: &Arc<Self>, mut child: Child) -> Option<Process> {
        let pid = Pid::from_child(&child);
        let mut leaders = self.leaders.lock().unwrap_or_else(PoisonError::into_inner);
        if self.stopped() {
            drop(leaders);
            let _ = process::stop_group(&mut child);
            return None;
        }
        leaders.push(pid);
        Some(Process {
            child,
            pid,
            stopper: self.clone(),
        })
    }
}

/// A process a watch started. Dropping it ends and reaps it.
pub(super) struct Process {
    child: Child,
    pid: Pid,
    stopper: Arc<Stopper>,
}

impl Drop for Process {
    fn drop(&mut self) {
        self.stopper
            .leaders
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|leader| *leader != self.pid);
        let _ = process::stop_group(&mut self.child);
    }
}

/// How a picture turns to stand as the device does. serve-sim sends an iOS
/// framebuffer upright even while the device is sideways or upside down, and
/// says so in `0x82`, as T3 Code's device view reads it. Simlock keeps saying
/// `portrait` and keeps touches in the upright frame, so its pictures stay as
/// they come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Turn {
    Upright,
    /// A quarter turn clockwise, for `landscape_left`.
    Clockwise,
    /// A quarter turn the other way, for `landscape_right`.
    Anticlockwise,
    /// For `portrait_upside_down`.
    Half,
}

impl Turn {
    const ALL: [Self; 4] = [
        Self::Upright,
        Self::Clockwise,
        Self::Anticlockwise,
        Self::Half,
    ];

    /// Only an iOS screen whose framebuffer is no wider than it is tall turns.
    fn of(platform: Platform, screen: &Screen) -> Self {
        if platform != Platform::Ios || screen.width > screen.height {
            return Self::Upright;
        }
        match screen.orientation {
            Orientation::Portrait => Self::Upright,
            Orientation::LandscapeLeft => Self::Clockwise,
            Orientation::LandscapeRight => Self::Anticlockwise,
            Orientation::UpsideDown => Self::Half,
        }
    }

    fn apply(self, image: DynamicImage) -> DynamicImage {
        match self {
            Self::Upright => image,
            Self::Clockwise => image.rotate90(),
            Self::Anticlockwise => image.rotate270(),
            Self::Half => image.rotate180(),
        }
    }

    /// A point on the turned picture, as fractions of the device's own frame.
    fn raw(self, (x, y): (f32, f32)) -> (f32, f32) {
        match self {
            Self::Upright => (x, y),
            Self::Clockwise => (y, 1. - x),
            Self::Anticlockwise => (1. - y, x),
            Self::Half => (1. - x, 1. - y),
        }
    }
}

pub(super) struct Picture {
    image: Arc<RenderImage>,
    /// As shown, after the turn.
    size: (u32, u32),
    /// How it was turned, so a press maps back into the frame it came from.
    turn: Turn,
}

fn picture(image: DynamicImage, turn: Turn) -> Picture {
    let (width, height) = (image.width(), image.height());
    let size = match turn {
        Turn::Clockwise | Turn::Anticlockwise => (height, width),
        Turn::Upright | Turn::Half => (width, height),
    };
    let image = if width.max(height) > 1024 {
        image.thumbnail(1024, 1024)
    } else {
        image
    };
    Picture {
        image: pictures::drawn(turn.apply(image)),
        size,
        turn,
    }
}

/// The newest picture, replaced as workers make them. The panel is told only
/// when the slot fills, so a fast stream can't queue redraws. Pictures turn as
/// the input socket last described the screen.
#[derive(Default)]
struct Latest {
    slot: Mutex<Option<Picture>>,
    turn: AtomicU8,
}

impl Latest {
    fn show(&self, image: DynamicImage, events: &async_channel::Sender<Event>) {
        let turn = Turn::ALL[usize::from(self.turn.load(Ordering::Relaxed)) % Turn::ALL.len()];
        let picture = picture(image, turn);
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.replace(picture).is_none() {
            let _ = events.try_send(Event::Picture);
        }
    }

    fn take(&self) -> Option<Picture> {
        self.slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    fn turn(&self, turn: Turn) {
        self.turn.store(turn as u8, Ordering::Relaxed);
    }
}

/// The watch the panel shows. Dropping it stops the workers and revokes input.
pub(super) struct Live {
    pub watch: Watch,
    platform: Platform,
    stage: Stage,
    input: InputState,
    picture: Option<Picture>,
    text: Entity<TextState>,
    note: Option<&'static str>,
    /// Where the finger is in the device's own frame while a touch lasts.
    touch: Option<(f32, f32)>,
    /// The screen takes the keyboard while it has this focus.
    focus: FocusHandle,
    focused: bool,
    outgoing: mpsc::Sender<Vec<Command>>,
    stopper: Arc<Stopper>,
    latest: Arc<Latest>,
    _task: Task<()>,
    /// Focus coming and going, and the window's activation.
    _heard: [Subscription; 3],
}

impl Drop for Live {
    fn drop(&mut self) {
        self.stopper.stop();
    }
}

impl Live {
    /// Without video, the owner can try the stream again.
    pub fn retryable(&self) -> bool {
        matches!(self.stage, Stage::Stills(_))
    }

    fn send(&mut self, commands: Vec<Command>) -> bool {
        self.input == InputState::Ready && self.outgoing.send(commands).is_ok()
    }

    /// Lifts every key still held down on the device, whatever the input's state.
    fn lift(&self) {
        let _ = self.outgoing.send(vec![Command::Lift]);
    }
}

impl Session {
    /// Ends the watch, if any, and frees its picture.
    pub(super) fn end_live(&mut self, cx: &mut App) {
        if let Some(mut live) = self.live.take()
            && let Some(picture) = live.picture.take()
        {
            cx.drop_image(picture.image, None);
        }
    }
}

fn media(
    lease: Shared,
    stopper: Arc<Stopper>,
    latest: Arc<Latest>,
    events: async_channel::Sender<Event>,
) {
    let outcome = stream(&lease, &stopper, &latest, &events);
    if stopper.stopped() {
        return;
    }
    let stills = matches!(outcome, Event::Stills(_));
    let _ = events.try_send(outcome);
    if stills {
        while !stopper.stopped() {
            match lease.screenshot(stopper.flag()) {
                Ok(Frame { preview, .. }) => latest.show(preview, &events),
                Err(why) => {
                    if !stopper.stopped() {
                        let _ = events.try_send(Event::Failed(why));
                    }
                    return;
                }
            }
            for _ in 0..STILL_PAUSE.as_millis() / 100 {
                if stopper.stopped() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

/// Shows the stream until it ends, and returns what comes after it.
fn stream(
    lease: &super::simlock::Lease,
    stopper: &Arc<Stopper>,
    latest: &Arc<Latest>,
    events: &async_channel::Sender<Event>,
) -> Event {
    let (_curl, mut body) = match lease.stream(stopper) {
        Ok(stream) => stream,
        Err(why) => return Event::Stills(why),
    };
    let mut read = vec![0; 64 << 10];
    let mut pending = Vec::new();
    let (head, start) = loop {
        match body.read(&mut read) {
            Ok(0) | Err(_) => return Event::Stills(STOPPED_EARLY),
            Ok(n) => pending.extend_from_slice(&read[..n]),
        }
        match frames::head(&pending) {
            Ok(Some(found)) => break found,
            Ok(None) => {}
            Err(why) => return Event::Stills(why),
        }
    };
    match head.status {
        200 => {}
        401 | 403 => return Event::Failed(REFUSED),
        // Simlock routes a lease's stream while the lease lives, and says
        // UNKNOWN_LEASE once it ended. Without that code, streaming is off.
        404 => {
            let answer = refusal(&mut body, pending.split_off(start), &mut read);
            return match simlock::lease_unknown(&answer) {
                true => Event::Gone(LEASE_ENDED),
                false => Event::Stills(NOT_STREAMED),
            };
        }
        415 => return Event::Stills(NOT_STREAMED),
        503 => return Event::Stills(WORKER_OFF),
        _ => return Event::Stills(STOPPED_EARLY),
    }
    let mut decoder = match (head.codec, lease.ffmpeg()) {
        (Some(Codec::Mjpeg), _) => None,
        (Some(Codec::H264), Some(ffmpeg)) => {
            match Decoder::start(ffmpeg, stopper, latest, events) {
                Ok(decoder) => Some(decoder),
                Err(why) => return Event::Stills(why),
            }
        }
        (Some(Codec::H264), None) => return Event::Stills(NO_FFMPEG),
        (None, _) => return Event::Stills(UNKNOWN_CODEC),
    };
    let _ = events.try_send(Event::Video);
    let show = |jpeg: &[u8]| {
        if let Ok(image) = frames::jpeg(jpeg) {
            latest.show(image, events);
        }
    };
    let mut demuxer = Demuxer::default();
    pending.drain(..start);
    loop {
        let chunks = match demuxer.push(&pending) {
            Ok(chunks) => chunks,
            Err(why) => return Event::Stills(why),
        };
        for chunk in chunks {
            let fed = match (chunk, &mut decoder) {
                (Chunk::End(why), _) => return Event::Gone(why),
                (Chunk::Description(record), Some(decoder)) => decoder.describe(&record),
                (Chunk::Picture(units), Some(decoder)) => decoder.picture(&units),
                (Chunk::Still(jpeg), Some(decoder)) => {
                    if !decoder.decoded.load(Ordering::Relaxed) {
                        show(jpeg.as_slice());
                    }
                    Ok(())
                }
                (Chunk::Picture(jpeg) | Chunk::Still(jpeg), None) => {
                    show(jpeg.as_slice());
                    Ok(())
                }
                (Chunk::Description(_), None) => Ok(()),
            };
            if let Err(why) = fed {
                return Event::Stills(why);
            }
        }
        pending.clear();
        match body.read(&mut read) {
            Ok(0) | Err(_) if stopper.decoder_ended.load(Ordering::Relaxed) => {
                return Event::Stills(NO_DECODER);
            }
            Ok(0) | Err(_) => return Event::Stills(STOPPED_EARLY),
            Ok(n) => pending.extend_from_slice(&read[..n]),
        }
    }
}

/// The body of a refusal, which a gateway ends. A body that never ends is read
/// only as far as it makes JSON.
fn refusal(body: &mut impl Read, mut answer: Vec<u8>, read: &mut [u8]) -> Vec<u8> {
    while answer.len() < MOST_REFUSAL
        && serde_json::from_slice::<serde::de::IgnoredAny>(&answer).is_err()
    {
        match body.read(read) {
            Ok(0) | Err(_) => break,
            Ok(n) => answer.extend_from_slice(&read[..n]),
        }
    }
    answer
}

/// `ffmpeg` reading Annex B on standard input and writing PPM pictures. Its
/// reader thread owns the process, so it is reaped only after the reader stops.
struct Decoder {
    input: ChildStdin,
    avc: Option<Avc>,
    scratch: Vec<u8>,
    decoded: Arc<AtomicBool>,
    stopper: Arc<Stopper>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl Drop for Decoder {
    fn drop(&mut self) {
        // Only the media worker drops this. Finish the reader before the
        // first screenshot, so a late frame can't replace it.
        self.stopper.end_video();
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

impl Decoder {
    fn start(
        ffmpeg: &Path,
        stopper: &Arc<Stopper>,
        latest: &Arc<Latest>,
        events: &async_channel::Sender<Event>,
    ) -> Result<Self, &'static str> {
        let mut command = sdk_command(ffmpeg);
        // Preserve the opening keyframe that ffmpeg reads while probing.
        // With "nobuffer", an idle screen can stay blank until the next one.
        command.args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostats",
            "-flags",
            "low_delay",
            "-probesize",
            "32",
            "-analyzeduration",
            "0",
            "-f",
            "h264",
            "-i",
            "pipe:0",
            "-an",
            "-vf",
            "scale=w='min(1024,iw)':h='min(1024,ih)':force_original_aspect_ratio=decrease",
            "-pix_fmt",
            "rgb24",
            "-c:v",
            "ppm",
            "-f",
            "image2pipe",
            "-flush_packets",
            "1",
            "pipe:1",
        ]);
        let (mut child, mut output) = process::companion(command).map_err(|_| NO_DECODER)?;
        let input = child.stdin.take();
        let owned = stopper.adopt(child).ok_or(NO_DECODER)?;
        let input = input.ok_or(NO_DECODER)?;
        let decoded = Arc::new(AtomicBool::new(false));
        let (shown, latest, events) = (decoded.clone(), latest.clone(), events.clone());
        let reader = std::thread::Builder::new()
            .name("globe-simlock-decoder".into())
            .spawn(move || {
                let mut pictures = Pictures::default();
                let mut read = vec![0; 256 << 10];
                while let Ok(n @ 1..) = output.read(&mut read) {
                    match pictures.push(&read[..n]) {
                        Ok(Some(rgb)) => {
                            shown.store(true, Ordering::Relaxed);
                            latest.show(DynamicImage::ImageRgb8(rgb), &events);
                        }
                        Ok(None) => {}
                        Err(_) => break,
                    }
                }
                // An idle device may send nothing more. Wake the stream
                // reader now instead of waiting for another write to fail.
                owned.stopper.decoder_ended.store(true, Ordering::Relaxed);
                owned.stopper.end_video();
            })
            .map_err(|_| NO_DECODER)?;
        Ok(Self {
            input,
            avc: None,
            scratch: Vec::new(),
            decoded,
            stopper: stopper.clone(),
            reader: Some(reader),
        })
    }

    fn describe(&mut self, record: &[u8]) -> Result<(), &'static str> {
        let avc = Avc::parse(record)?;
        self.input.write_all(&avc.header).map_err(|_| NO_DECODER)?;
        self.avc = Some(avc);
        Ok(())
    }

    /// Pictures before the first description can't be decoded, so they are skipped.
    fn picture(&mut self, units: &[u8]) -> Result<(), &'static str> {
        let Some(avc) = &self.avc else {
            return Ok(());
        };
        self.scratch.clear();
        avc.annex_b(units, &mut self.scratch)?;
        self.input.write_all(&self.scratch).map_err(|_| NO_DECODER)
    }
}

/// A point on the shown screen as fractions of it. `clamp` keeps a drag that
/// leaves the picture on its edge.
fn fraction(bounds: Bounds<Pixels>, at: Point<Pixels>, clamp: bool) -> Option<(f32, f32)> {
    let local = at - bounds.origin;
    let x = f32::from(local.x) / f32::from(bounds.size.width);
    let y = f32::from(local.y) / f32::from(bounds.size.height);
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    if clamp {
        return Some((x.clamp(0., 1.), y.clamp(0., 1.)));
    }
    ((0.0..=1.).contains(&x) && (0.0..=1.).contains(&y)).then_some((x, y))
}

impl Shell {
    fn watched(&mut self, watch: &Watch) -> Option<&mut Live> {
        self.devices
            .session
            .as_mut()?
            .live
            .as_mut()
            .filter(|live| live.watch == *watch)
    }

    /// Starts watching a held lease, ending any earlier watch first.
    pub(super) fn watch_pool_device(
        &mut self,
        key: &LeaseKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(lease) = self.devices.pool.lease(key) else {
            return;
        };
        let Some(session) = &mut self.devices.session else {
            return;
        };
        session.end_live(cx);
        self.devices.pool.watches += 1;
        let watch = Watch {
            lease: key.clone(),
            generation: self.devices.pool.watches,
        };
        let stopper = Arc::new(Stopper::default());
        let latest = Arc::new(Latest::default());
        let (events, heard) = async_channel::unbounded();
        let (outgoing, queued) = mpsc::channel();
        let started = {
            let (lease, stopper, latest, events) = (
                lease.clone(),
                stopper.clone(),
                latest.clone(),
                events.clone(),
            );
            std::thread::Builder::new()
                .name("globe-simlock-screen".into())
                .spawn(move || media(lease, stopper, latest, events))
        }
        .and_then(|_| {
            let (lease, stopper) = (lease.clone(), stopper.clone());
            std::thread::Builder::new()
                .name("globe-simlock-input".into())
                .spawn(move || match lease.input(&stopper) {
                    Ok(socket) => input::pump(socket, queued, stopper, events),
                    Err(denied) => {
                        let _ = events.try_send(match denied {
                            Denied::Token => Event::Failed(REFUSED),
                            Denied::Lease => Event::Gone(LEASE_ENDED),
                            Denied::Off(why) => Event::Input(InputState::Off(why)),
                        });
                    }
                })
        });
        if started.is_err() {
            stopper.stop();
            self.devices.pool.message = Some(Err("Globe could not start watching the device."));
            cx.notify();
            return;
        }
        let text = cx.new(|cx| TextState::new(window, cx).placeholder("Text to type"));
        let focus = cx.focus_handle().tab_stop(true);
        let heard_focus = {
            let (gained, lost, left) = (watch.clone(), watch.clone(), watch.clone());
            [
                cx.on_focus(&focus, window, move |shell, _, cx| {
                    shell.focus_live(&gained, true, cx)
                }),
                cx.on_blur(&focus, window, move |shell, _, cx| {
                    shell.focus_live(&lost, false, cx)
                }),
                cx.observe_window_activation(window, move |shell, window, cx| {
                    if !window.is_window_active() {
                        shell.leave_live(&left, cx);
                    }
                }),
            ]
        };
        let current = watch.clone();
        let task = cx.spawn(async move |this, cx| {
            while let Ok(event) = heard.recv().await {
                let go = this
                    .update(cx, |shell, cx| shell.live_event(&current, event, cx))
                    .unwrap_or(false);
                if !go {
                    return;
                }
                cx.background_executor().timer(FRAME).await;
            }
        });
        session.live = Some(Live {
            watch,
            platform: lease.offer.platform,
            stage: Stage::Connecting,
            input: InputState::Connecting,
            picture: None,
            text,
            note: None,
            touch: None,
            focus,
            focused: false,
            outgoing,
            stopper,
            latest,
            _task: task,
            _heard: heard_focus,
        });
        cx.notify();
    }

    /// Applies one report. False once the watch it belongs to is over.
    fn live_event(&mut self, watch: &Watch, event: Event, cx: &mut Context<Self>) -> bool {
        let Some(live) = self.watched(watch) else {
            return false;
        };
        let ended = match event {
            Event::Video => {
                live.stage = Stage::Video;
                None
            }
            Event::Picture => {
                if let Some(picture) = live.latest.take()
                    && let Some(old) = live.picture.replace(picture)
                {
                    cx.drop_image(old.image, None);
                }
                None
            }
            Event::Stills(why) => {
                live.stage = Stage::Stills(why);
                None
            }
            Event::Input(state) => {
                live.input = state;
                if state != InputState::Ready {
                    live.touch = None;
                }
                None
            }
            Event::Screen(screen) => {
                live.latest.turn(Turn::of(live.platform, &screen));
                None
            }
            Event::Failed(why) => Some((why, false)),
            Event::Gone(why) => Some((why, true)),
        };
        if let Some((why, gone)) = ended {
            if let Some(session) = &mut self.devices.session {
                session.end_live(cx);
            }
            if gone {
                self.drop_lease(&watch.lease, cx);
            }
            self.devices.pool.message = Some(Err(why));
        }
        cx.notify();
        ended.is_none()
    }

    pub(super) fn stop_watching(&mut self, lease: &LeaseKey, cx: &mut Context<Self>) {
        if let Some(session) = &mut self.devices.session
            && session
                .live
                .as_ref()
                .is_some_and(|live| live.watch.lease == *lease)
        {
            session.end_live(cx);
            cx.notify();
        }
    }

    /// Sends a touch at a point of the shown picture. A move or end counts only
    /// within a touch this watch began.
    fn touch_live(&mut self, watch: &Watch, phase: Phase, at: Option<(f32, f32)>) {
        let Some(live) = self.watched(watch) else {
            return;
        };
        let turn = live.picture.as_ref().map_or(Turn::Upright, |p| p.turn);
        let Some(at) = at.map(|at| turn.raw(at)).or(live.touch) else {
            return;
        };
        let send = match (phase, live.touch) {
            (Phase::Begin, _) => true,
            (Phase::Move, Some(last)) => {
                (at.0 - last.0).abs().max((at.1 - last.1).abs()) >= MOVE_STEP
            }
            (Phase::End, Some(_)) => true,
            (Phase::Move | Phase::End, None) => false,
        };
        if !send {
            return;
        }
        live.touch = (phase != Phase::End).then_some(at);
        if !live.send(vec![Command::Touch(phase, at.0, at.1)]) {
            live.touch = None;
        }
    }

    /// Sends what the keyboard did while the screen had the focus. False when
    /// input isn't ready, so that the key goes on to Globe.
    fn key_live(&mut self, watch: &Watch, command: Command) -> bool {
        self.watched(watch)
            .is_some_and(|live| live.send(vec![command]))
    }

    fn focus_live(&mut self, watch: &Watch, focused: bool, cx: &mut Context<Self>) {
        if let Some(live) = self.watched(watch) {
            live.focused = focused;
            if !focused {
                live.lift();
            }
            cx.notify();
        }
    }

    /// The window went to the background, where this computer's keys and
    /// button may come up unseen, so the device's do now.
    fn leave_live(&mut self, watch: &Watch, cx: &mut Context<Self>) {
        let Some(live) = self.watched(watch) else {
            return;
        };
        live.lift();
        if let Some((x, y)) = live.touch.take() {
            live.send(vec![Command::Touch(Phase::End, x, y)]);
        }
        cx.notify();
    }

    fn press_live(&mut self, watch: &Watch, press: Press, cx: &mut Context<Self>) {
        if let Some(live) = self.watched(watch) {
            live.note = None;
            live.send(input::press(press));
            cx.notify();
        }
    }

    fn type_live(&mut self, watch: &Watch, window: &mut Window, cx: &mut Context<Self>) {
        let Some(live) = self.watched(watch) else {
            return;
        };
        let text = live.text.read(cx).value().to_string();
        match input::typed(&text) {
            Ok(keys) => {
                if live.send(keys) {
                    live.note = None;
                    live.text
                        .update(cx, |field, cx| field.set_value("", window, cx));
                }
            }
            Err(why) => live.note = Some(why),
        }
        cx.notify();
    }

    pub(super) fn live_view(&self, live: &Live, cx: &mut Context<Self>) -> Div {
        let note = |text: SharedString| {
            div()
                .text_size(ui::pt(13.))
                .line_height(ui::pt(19.))
                .text_color(ui::MUTED)
                .child(text)
        };
        let row = || div().flex().flex_wrap().items_center().gap(px(8.));
        let screen: SharedString = match live.stage {
            Stage::Connecting => "Connecting to the live screen…".into(),
            Stage::Video => "Live screen.".into(),
            Stage::Stills(why) => format!("{why} Showing a screenshot every few seconds.").into(),
        };
        let control: SharedString = match live.input {
            InputState::Connecting => "Connecting input…".into(),
            InputState::Ready if live.focused => {
                "Your keyboard types on the device. Click outside the screen to type in Globe again."
                    .into()
            }
            InputState::Ready => {
                "Click or drag on the screen to touch it. After a click, your keyboard types on the device."
                    .into()
            }
            InputState::Off(why) => why.into(),
        };
        let ready = live.input == InputState::Ready;
        const WAIT: &str = "Input is not connected.";
        let watch = live.watch.clone();
        let key = |id: &'static str, label: &'static str, press: Press| {
            button(id, label)
                .small()
                .when(!ready, |b| b.off(WAIT))
                .acts_on(watch.clone())
                .on_click(
                    cx.listener(move |s, watch: &Watch, _, cx| s.press_live(watch, press, cx)),
                )
        };
        let mut buttons = row().child(key("device-pool-home", "Home", Press::Home));
        if live.platform == Platform::Android {
            buttons = buttons.child(key("device-pool-back", "Back", Press::Back));
        }
        buttons = buttons.child(key("device-pool-recents", "Recents", Press::Recents));
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .min_w_0()
            .child(note(screen))
            .child(note(control));
        if let Some(surface) = live.surface(cx) {
            column = column.child(surface);
        }
        column = column
            .child(buttons)
            .child(
                TextField::new(&live.text)
                    .aria_label("Text to type on the device")
                    .disabled(!ready)
                    .w_full(),
            )
            .child(
                row()
                    .child(
                        button("device-pool-type", "Type on device")
                            .small()
                            .when(!ready, |b| b.off(WAIT))
                            .acts_on(watch.clone())
                            .on_click(cx.listener(|s, watch: &Watch, window, cx| {
                                s.type_live(watch, window, cx)
                            })),
                    )
                    .child(key("device-pool-enter", "Enter", Press::Enter))
                    .child(key("device-pool-delete", "Delete", Press::Delete)),
            )
            .child(note(
                "Typing uses a US keyboard layout. Use test text only.".into(),
            ));
        if let Some(why) = live.note {
            column = column.child(note(why.into()).text_color(ui::DANGER));
        }
        column.child(
            row().child(
                button("device-pool-stop", "Stop watching")
                    .quiet()
                    .small()
                    .acts_on(watch.clone())
                    .on_click(
                        cx.listener(|s, watch: &Watch, _, cx| s.stop_watching(&watch.lease, cx)),
                    ),
            ),
        )
    }
}

impl Live {
    fn surface(&self, cx: &Context<Shell>) -> Option<AnyElement> {
        let picture = self.picture.as_ref()?;
        let (width, height) = picture.size;
        let scale = (330. / width as f32).min(374. / height as f32);
        let bounds = Rc::new(Cell::new(Bounds::default()));
        let shown = bounds.clone();
        let (press, release, hold) = (self.watch.clone(), self.watch.clone(), self.watch.clone());
        let surface = div()
            .id("device-pool-screen")
            .debug_selector(|| "device-pool-screen".into())
            .role(Role::Application)
            .aria_label("Leased device screen")
            .track_focus(&self.focus)
            .w(px(width as f32 * scale))
            .h(px(height as f32 * scale))
            .flex_shrink_0()
            .relative()
            .child(img(ImageSource::Render(picture.image.clone())).size_full())
            .when(self.focused, |s| s.child(ui::ring(2.)))
            // Keys with Command, Super or Fn are shortcuts of Globe or the system.
            .on_key_down(cx.listener(move |shell, event: &KeyDownEvent, _, cx| {
                let keys = &event.keystroke;
                if keys.modifiers.platform || keys.modifiers.function {
                    return;
                }
                if let Some(usage) = input::keyboard(&keys.key)
                    && shell.key_live(&press, Command::Key(Stroke::Down, usage))
                {
                    cx.stop_propagation();
                }
            }))
            .on_key_up(cx.listener(move |shell, event: &KeyUpEvent, _, cx| {
                if let Some(usage) = input::keyboard(&event.keystroke.key)
                    && shell.key_live(&release, Command::Key(Stroke::Up, usage))
                {
                    cx.stop_propagation();
                }
            }))
            .on_modifiers_changed(cx.listener(
                move |shell, event: &ModifiersChangedEvent, _, _| {
                    shell.key_live(&hold, Command::Modifiers(event.modifiers));
                },
            ));
        if self.input != InputState::Ready {
            let measure = canvas(move |rect, _, _| shown.set(rect), |_, _, _, _| {});
            return Some(
                surface
                    .child(measure.absolute().inset_0())
                    .into_any_element(),
            );
        }
        let (begin, drag, lift) = (self.watch.clone(), self.watch.clone(), self.watch.clone());
        let (down, moved, up) = (bounds.clone(), bounds.clone(), bounds);
        let focus = self.focus.clone();
        // Like a captured pointer: a drag that leaves the screen goes on, held
        // at its edge, until the button comes up anywhere in the window.
        let moving = cx.listener(move |shell, event: &MouseMoveEvent, _, _| {
            if event.pressed_button == Some(MouseButton::Left) {
                let at = fraction(moved.get(), event.position, true);
                shell.touch_live(&drag, Phase::Move, at);
            }
        });
        let lifting = cx.listener(move |shell, event: &MouseUpEvent, _, _| {
            if event.button == MouseButton::Left {
                let at = fraction(up.get(), event.position, true);
                shell.touch_live(&lift, Phase::End, at);
            }
        });
        let capture = canvas(
            move |rect, _, _| shown.set(rect),
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        moving(event, window, cx);
                    }
                });
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Capture {
                        lifting(event, window, cx);
                    }
                });
            },
        );
        Some(
            surface
                .cursor_pointer()
                .child(capture.absolute().inset_0())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |shell, event: &MouseDownEvent, window, cx| {
                        if let Some(at) = fraction(down.get(), event.position, false) {
                            window.focus(&focus, cx);
                            shell.touch_live(&begin, Phase::Begin, Some(at));
                            cx.stop_propagation();
                        }
                    }),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;
