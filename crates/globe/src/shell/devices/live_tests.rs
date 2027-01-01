//! Watching a leased device as the owner does, against a stand-in `curl`,
//! `agent-device` and `ffmpeg`, and a real input socket on this computer. No
//! gateway, device or credential is real.
use super::frames::tests::{RECORD, frame};
use super::input::{Orientation, Screen};
use super::{Event, InputState, LEASE_ENDED, Live, NO_FFMPEG, NOT_STREAMED, Stage, Stopper, Turn};
use crate::shell::{
    Panel, Shell,
    devices::{
        service::sdk_command,
        simlock::{
            Platform,
            tests::{Fake, TOKEN},
        },
    },
    tests::{click, setup},
};
use gpui::{
    Entity, KeyDownEvent, KeyUpEvent, Keystroke, Modifiers, MouseButton, Pixels, Point,
    TestAppContext, VisualTestContext, point, px, size,
};
use image::{DynamicImage, Rgb, RgbImage};
use rustix::process::{Pid, WaitId, WaitIdOptions, test_kill_process, waitid};
use std::{
    net::{TcpListener, TcpStream},
    os::unix::process::CommandExt,
    path::Path,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tungstenite::{
    Message,
    handshake::server::{ErrorResponse, Request, Response},
    protocol::{CloseFrame, frame::coding::CloseCode},
};

const MJPEG: &str = "HTTP/1.1 200 OK\r\nsimlock-stream-codec: mjpeg\r\nsimlock-stream-width: 18\r\nsimlock-stream-height: 32\r\n\r\n";
const H264: &str = "HTTP/1.1 200 OK\r\nsimlock-stream-codec: h264\r\n\r\n";
const UNKNOWN_LEASE: &str =
    r#"{"error":{"code":"UNKNOWN_LEASE","message":"Unknown lease: lease-1"}}"#;
const UPRIGHT: &str = r#"{"width":18,"height":32,"orientation":"portrait"}"#;

fn tagged(tag: u8, body: &str) -> Vec<u8> {
    let mut out = vec![tag];
    out.extend(body.as_bytes());
    out
}

fn jpeg() -> Vec<u8> {
    let mut bytes = Vec::new();
    DynamicImage::new_rgb8(18, 32)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Jpeg,
        )
        .expect("jpeg");
    bytes
}

/// A stand-in for the gateway's input socket. It admits input, says the
/// screen's size, and keeps what it hears.
#[derive(Default)]
struct Gate {
    opened: Mutex<Vec<String>>,
    heard: Mutex<Vec<serde_json::Value>>,
    closed: AtomicUsize,
    /// A close the gateway sends next, as when Simlock ends the lease.
    end: Mutex<Option<(u16, &'static str)>>,
    /// What the gateway says first, in place of `0x83` and an upright `0x82`.
    greeting: Mutex<Option<Vec<Vec<u8>>>>,
    /// The status and body the gateway refuses the socket with.
    refusal: Mutex<Option<(u16, &'static str)>>,
}

impl Gate {
    fn greeting(self: Arc<Self>, messages: Vec<Vec<u8>>) -> Arc<Self> {
        *self.greeting.lock().unwrap() = Some(messages);
        self
    }

    fn refusing(self: Arc<Self>, status: u16, body: &'static str) -> Arc<Self> {
        *self.refusal.lock().unwrap() = Some((status, body));
        self
    }

    /// The last message the gateway heard.
    fn last(&self) -> serde_json::Value {
        self.heard().last().cloned().unwrap_or_default()
    }

    /// Stop accepting when the test drops its gate. Waiting for a fixed
    /// number of connections left a listener behind after single-watch tests.
    fn start(self: &Arc<Self>) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let port = listener.local_addr().expect("address").port();
        listener
            .set_nonblocking(true)
            .expect("nonblocking listener");
        let owner = Arc::downgrade(self);
        std::thread::spawn(move || {
            while let Some(gate) = owner.upgrade() {
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).expect("blocking test socket");
                        std::thread::spawn(move || gate.serve(stream));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error)
                        if matches!(
                            error.kind(),
                            std::io::ErrorKind::Interrupted | std::io::ErrorKind::ConnectionAborted
                        ) => {}
                    Err(error) => panic!("test socket: {error}"),
                }
            }
        });
        port
    }

    fn heard(&self) -> Vec<serde_json::Value> {
        self.heard.lock().unwrap().clone()
    }

    fn closed(&self) -> usize {
        self.closed.load(Ordering::Relaxed)
    }

    /// Every socket that opened has closed.
    fn all_closed(&self) -> bool {
        self.closed() == self.opened.lock().unwrap().len()
    }

    fn serve(&self, stream: TcpStream) {
        let poll = stream.try_clone().expect("clone");
        let answer = |request: &Request, response: Response| {
            let refused = |status: u16, body: Option<String>| -> ErrorResponse {
                tungstenite::http::Response::builder()
                    .status(status)
                    .body(body)
                    .unwrap()
            };
            let bearer = format!("Bearer {TOKEN}");
            let sent = request
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok());
            if sent != Some(bearer.as_str()) {
                return Err(refused(401, None));
            }
            if let Some((status, body)) = *self.refusal.lock().unwrap() {
                return Err(refused(status, Some(body.into())));
            }
            self.opened
                .lock()
                .unwrap()
                .push(request.uri().path().to_owned());
            Ok(response)
        };
        let Ok(mut socket) = tungstenite::accept_hdr(stream, answer) else {
            return;
        };
        let greeting = self.greeting.lock().unwrap().clone();
        let greeting = greeting.unwrap_or_else(|| vec![vec![0x83], tagged(0x82, UPRIGHT)]);
        let greeted = greeting
            .into_iter()
            .all(|message| socket.send(Message::binary(message)).is_ok())
            && poll
                .set_read_timeout(Some(Duration::from_millis(20)))
                .is_ok();
        if greeted {
            loop {
                if let Some((code, reason)) = self.end.lock().unwrap().take() {
                    let _ = socket.close(Some(CloseFrame {
                        code: CloseCode::from(code),
                        reason: reason.into(),
                    }));
                    let _ = socket.flush();
                }
                match socket.read() {
                    Ok(Message::Binary(data)) => {
                        let (tag, body) = data.split_first().unwrap();
                        let mut value: serde_json::Value = serde_json::from_slice(body).unwrap();
                        value["tag"] = (*tag).into();
                        self.heard.lock().unwrap().push(value);
                    }
                    Ok(_) => {}
                    Err(tungstenite::Error::Io(e))
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) => {}
                    Err(_) => break,
                }
            }
        }
        self.closed.fetch_add(1, Ordering::Relaxed);
    }
}

/// Runs the app until `done` holds. Workers run on their own threads, so this
/// waits for them in short steps.
#[track_caller]
fn settle(view: &mut VisualTestContext, mut done: impl FnMut(&mut VisualTestContext) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        view.run_until_parked();
        if done(view) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out");
        view.executor().advance_clock(Duration::from_millis(20));
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A process that has not been reaped, zombies included.
fn running(pid: u32) -> bool {
    Pid::from_raw(pid as i32).is_some_and(|pid| test_kill_process(pid).is_ok())
}

/// Opens Devices in a fresh project with the fake pool, and lists its offers.
fn open<'a>(
    cx: &'a mut TestAppContext,
    fake: &Fake,
) -> (tempfile::TempDir, Entity<Shell>, &'a mut VisualTestContext) {
    let dir = tempfile::tempdir().expect("fixture");
    let project = dir.path().join("project");
    std::fs::create_dir(&project).expect("project");
    cx.executor().allow_parking();
    let (shell, view) = setup(cx);
    view.simulate_resize(size(px(1180.), px(2400.)));
    let client = fake.client.clone();
    view.update(|window, cx| {
        cx.set_reduce_motion(true);
        shell.update(cx, |s, cx| {
            s.preferences = Some(dir.path().join("spaces.json"));
            s.open_folders(vec![project], window, cx);
            s.open_panel(Panel::Devices, window, cx);
            s.devices.pool.fixture = Some(client);
        });
    });
    view.run_until_parked();
    click(view, "device-pool-find");
    view.run_until_parked();
    (dir, shell, view)
}

fn press(view: &mut VisualTestContext, id: &'static str) {
    click(view, id);
    view.run_until_parked();
}

fn live<R>(
    shell: &Entity<Shell>,
    view: &mut VisualTestContext,
    read: impl FnOnce(Option<&Live>) -> R,
) -> R {
    view.update(|_, cx| {
        read(
            shell
                .read(cx)
                .devices
                .session
                .as_ref()
                .and_then(|s| s.live.as_ref()),
        )
    })
}

fn ready(shell: &Entity<Shell>) -> impl FnMut(&mut VisualTestContext) -> bool + '_ {
    move |view| {
        live(shell, view, |watch| {
            watch.is_some_and(|l| l.input == InputState::Ready && l.picture.is_some())
        })
    }
}

/// Closes Devices and waits for every stream the test opened to stop, so no
/// stand-in outlives the test.
fn close(shell: &Entity<Shell>, view: &mut VisualTestContext, fake: &Fake) {
    view.update(|window, cx| shell.update(cx, |s, cx| s.close_settings(window, cx)));
    settle(view, |_| {
        fake.streams().into_iter().all(|pid| !running(pid))
    });
}

fn leases(shell: &Entity<Shell>, view: &mut VisualTestContext) -> usize {
    view.update(|_, cx| shell.read(cx).devices.pool.lease_count())
}

fn message(
    shell: &Entity<Shell>,
    view: &mut VisualTestContext,
) -> Option<Result<&'static str, &'static str>> {
    view.update(|_, cx| shell.read(cx).devices.pool.message)
}

/// A point of the shown screen, as fractions of it.
fn on_screen(view: &mut VisualTestContext, x: f32, y: f32) -> Point<Pixels> {
    let bounds = view.debug_bounds("device-pool-screen").expect("screen");
    point(
        bounds.origin.x + bounds.size.width * x,
        bounds.origin.y + bounds.size.height * y,
    )
}

fn key_down(view: &mut VisualTestContext, keystroke: Keystroke) {
    view.simulate_event(KeyDownEvent {
        keystroke,
        is_held: false,
        prefer_character_input: false,
    });
}

fn key_up(view: &mut VisualTestContext, keystroke: Keystroke) {
    view.simulate_event(KeyUpEvent { keystroke });
}

fn stroke(source: &'static str) -> Keystroke {
    Keystroke::parse(source).expect("keystroke")
}

/// What the gateway heard of each key, after the first `skip` messages.
fn keys(gate: &Gate, skip: usize) -> Vec<(String, u64)> {
    gate.heard()[skip..]
        .iter()
        .map(|m| {
            (
                m["type"].as_str().unwrap().to_owned(),
                m["usage"].as_u64().unwrap(),
            )
        })
        .collect()
}

fn pressed(kind: &str, usage: u64) -> (String, u64) {
    (kind.to_owned(), usage)
}

fn focused(shell: &Entity<Shell>, view: &mut VisualTestContext) -> bool {
    live(shell, view, |l| l.is_some_and(|l| l.focused))
}

fn close_to(value: &serde_json::Value, expected: f64) -> bool {
    value.as_f64().is_some_and(|n| (n - expected).abs() < 0.02)
}

#[gpui::test]
fn a_watched_device_shows_its_screen_and_takes_touches_and_text_until_devices_closes(
    cx: &mut TestAppContext,
) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    let mut body = frame(4, &jpeg());
    body.extend(frame(2, &jpeg()));
    fake.stream(MJPEG, &body);
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    assert!(fake.streams().is_empty(), "leasing watches nothing");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    assert_eq!(
        live(&shell, view, |l| l.map(|l| l.stage)),
        Some(Stage::Video)
    );
    assert_eq!(*gate.opened.lock().unwrap(), ["/v1/leases/lease-1/input"]);

    let center = view
        .debug_bounds("device-pool-screen")
        .expect("screen")
        .center();
    view.simulate_click(center, Modifiers::default());
    settle(view, |_| gate.heard().len() >= 2);
    let touches = gate.heard();
    assert_eq!(
        (touches[0]["tag"].clone(), touches[0]["type"].clone()),
        (3.into(), "begin".into())
    );
    assert_eq!(touches[1]["type"], "end");
    assert!((touches[0]["x"].as_f64().unwrap() - 0.5).abs() < 0.05);
    assert!((touches[0]["y"].as_f64().unwrap() - 0.5).abs() < 0.05);

    view.update(|window, cx| {
        shell.update(cx, |s, cx| {
            let live = s.devices.session.as_ref().unwrap().live.as_ref().unwrap();
            live.text
                .update(cx, |field, cx| field.set_value("Hi", window, cx));
        })
    });
    press(view, "device-pool-type");
    // Shift, H, Shift and i, each pressed and released.
    settle(view, |_| gate.heard().len() >= 2 + 6);
    let keys: Vec<_> = gate.heard()[2..]
        .iter()
        .map(|m| m["usage"].as_u64().unwrap())
        .collect();
    assert_eq!(keys, [0xe1, 0x0b, 0x0b, 0xe1, 0x0c, 0x0c]);

    let stream = fake.streams()[0];
    view.update(|window, cx| shell.update(cx, |s, cx| s.close_settings(window, cx)));
    settle(view, |_| !running(stream) && gate.closed() == 1);
    assert!(!fake.calls().contains(TOKEN));
    assert_eq!(leases(&shell, view), 1, "the lease outlives the watch");
}

#[gpui::test]
fn watching_another_lease_ends_the_first_watch_and_drops_its_late_reports(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    let first = live(&shell, view, |l| l.unwrap().watch.clone());

    press(view, "device-pool-live-1");
    settle(view, |view| {
        live(&shell, view, |l| {
            l.is_some_and(|l| l.watch != first && l.input == InputState::Ready)
        }) && gate.closed() == 1
    });
    let old = fake.streams()[0];
    settle(view, |_| !running(old));
    let second = live(&shell, view, |l| l.unwrap().watch.clone());
    assert_ne!(first.lease, second.lease);

    // A report for the first watch that arrives now changes nothing.
    let kept = view
        .update(|_, cx| shell.update(cx, |s, cx| s.live_event(&first, Event::Failed("late"), cx)));
    assert!(!kept);
    assert_eq!(
        live(&shell, view, |l| l.map(|l| l.watch.clone())),
        Some(second)
    );
    assert_eq!(message(&shell, view), None);
    close(&shell, view, &fake);
}

#[gpui::test]
fn a_lease_the_stream_says_ended_is_forgotten_and_its_watch_stops(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    let mut body = frame(4, &jpeg());
    body.extend(frame(7, br#"{"reason":"expired"}"#));
    fake.stream(MJPEG, &body);
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, |view| leases(&shell, view) == 0);
    assert!(live(&shell, view, |l| l.is_none()));
    assert_eq!(message(&shell, view), Some(Err("The lease expired.")));
    assert!(view.debug_bounds("device-pool-return-0").is_none());
    settle(view, |_| gate.all_closed());
}

#[gpui::test]
fn the_gateway_closing_input_for_an_ended_lease_stops_the_watch(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    let stream = fake.streams()[0];
    *gate.end.lock().unwrap() = Some((4001, "killed"));
    settle(view, |view| live(&shell, view, |l| l.is_none()));
    settle(view, |_| !running(stream));
    assert_eq!(
        message(&shell, view),
        Some(Err("An operator ended the lease."))
    );
    assert_eq!(leases(&shell, view), 0);
}

#[gpui::test]
fn returning_a_watched_device_stops_the_watch_before_the_lease_ends(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    let stream = fake.streams()[0];
    click(view, "device-pool-return-0");
    assert!(
        live(&shell, view, |l| l.is_none()),
        "input is revoked at the press"
    );
    settle(view, |_| {
        !running(stream) && fake.count("agent close") == 1 && gate.closed() == 1
    });
    assert_eq!(leases(&shell, view), 0);
}

#[gpui::test]
fn without_ffmpeg_an_h264_screen_says_why_and_shows_screenshots(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    let mut body = frame(1, RECORD);
    body.extend(frame(2, &[0, 2, 0x65, 0x88]));
    fake.stream(H264, &body);
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    assert_eq!(
        live(&shell, view, |l| l
            .map(|l| (l.stage, l.picture.as_ref().map(|p| p.size)))),
        Some((Stage::Stills(NO_FFMPEG), Some((18, 32))))
    );
    assert!(fake.count("agent screenshot") >= 1);
    assert!(view.debug_bounds("device-pool-screen").is_some());
    assert!(
        view.debug_bounds("device-pool-live-0").is_some(),
        "the owner can retry"
    );
    close(&shell, view, &fake);
}

fn h264(gate: &Arc<Gate>) -> Fake {
    // Parameter sets from RECORD followed by the IDR unit in frame 2.
    let expected = b"\0\0\0\x01\x67\x42\0\0\0\x01\x68\0\0\0\x01\x65\x88";
    let fake = Fake::local(gate.start()).decoding(expected);
    let mut body = frame(1, RECORD);
    body.extend(frame(2, &[0, 2, 0x65, 0x88]));
    fake.stream(H264, &body);
    fake
}

#[gpui::test]
fn a_decoder_that_exits_while_the_screen_is_idle_falls_back_to_stills(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = h264(&gate);
    fake.set("fail-decoder", "yes");
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    // The gateway keeps stdout open and sends nothing after the first picture.
    // Recovery cannot depend on a second frame reaching the broken pipe.
    settle(view, ready(&shell));
    assert_eq!(
        live(&shell, view, |watch| watch.map(|w| w.stage)),
        Some(Stage::Stills(super::NO_DECODER))
    );
    assert_eq!(fake.count("ffmpeg "), 1);
    assert!(fake.count("agent screenshot") >= 1);
    assert_eq!(fake.streams().len(), 2);
    assert!(fake.streams().iter().all(|pid| !running(*pid)));
    assert_eq!(leases(&shell, view), 1);
    let center = on_screen(view, 0.5, 0.5);
    view.simulate_click(center, Modifiers::default());
    settle(view, |_| gate.heard().len() >= 2);
    assert_eq!(gate.heard()[1]["type"], "end");
    close(&shell, view, &fake);
}

#[gpui::test]
fn ffmpeg_turns_an_h264_screen_into_pictures(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = h264(&gate);
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, |view| {
        live(&shell, view, |live| {
            let live = live.expect("watch ended before the decoder returned a picture");
            assert!(
                !matches!(live.stage, Stage::Stills(_)),
                "unexpected fallback: {:?}",
                live.stage
            );
            live.picture.as_ref().is_some_and(|p| p.size == (4, 6))
        })
    });
    assert_eq!(
        live(&shell, view, |l| l.map(|l| l.stage)),
        Some(Stage::Video)
    );
    assert_eq!(fake.count("ffmpeg "), 1);
    assert_eq!(fake.count("agent screenshot"), 0);
    close(&shell, view, &fake);
}

#[test]
#[ignore = "set GLOBE_TEST_FFMPEG to an installed ffmpeg executable"]
fn the_first_h264_picture_is_visible_before_the_stream_closes() {
    use futures_lite::future::FutureExt as _;
    let path = std::env::var_os("GLOBE_TEST_FFMPEG").expect("ffmpeg path");
    let stopper = Arc::new(Stopper::default());
    let latest = Arc::new(super::Latest::default());
    let (tx, rx) = async_channel::bounded(1);
    let mut decoder = super::Decoder::start(Path::new(&path), &stopper, &latest, &tx).unwrap();
    // Six frames of a synthetic 48 × 64 solid color, encoded with x264
    // baseline and zerolatency. Only the first picture is a keyframe.
    decoder.describe(b"\x01\x42\xc0\x0a\xfd\xe1\x00\x17\x67\x42\xc0\x0a\xd9\x0c\x9b\x01\x10\x00\x00\x03\x00\x10\x00\x00\x03\x01\x48\xf1\x22\x64\x80\x01\x00\x05\x68\xcb\x83\xcb\x20").unwrap();
    for picture in [
        b"\x00\x1c\x65\x88\x84\x04\xbc\x46\x28\x00\x0d\x6f\xc7\x00\x01\x3d\x68\xe0\x00\x20\xf7\x27\x27\x5d\x75\xd7\x5d\x75\xd7\x5e".as_slice(),
        b"\x00\x06\x41\x9a\x38\x0b\xf8\xd8".as_slice(),
        b"\x00\x06\x41\x9a\x54\x02\xfe\x36".as_slice(),
        b"\x00\x06\x41\x9a\x60\x17\xf1\xb0".as_slice(),
        b"\x00\x06\x41\x9a\x80\x17\xf1\xb0".as_slice(),
        b"\x00\x06\x41\x9a\xa0\x17\xf1\xb0".as_slice(),
    ] {
        decoder.picture(picture).unwrap();
    }
    let arrived = async_io::block_on(async { rx.recv().await.is_ok() }.or(async {
        async_io::Timer::after(std::time::Duration::from_secs(10)).await;
        false
    }));
    stopper.stop();
    assert!(arrived, "the decoder lost the opening keyframe");
    assert_eq!(latest.take().unwrap().size, (48, 64));
}

#[test]
fn a_stopper_ends_what_it_adopted_and_anything_adopted_after_it_stopped() {
    let spawn = || {
        sdk_command(Path::new("/bin/sleep"))
            .arg("600")
            .stdout(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("sleep")
    };
    let stopper = Arc::new(Stopper::default());
    let held = stopper.adopt(spawn()).expect("adopted");
    let pid = held.pid;
    stopper.stop();
    let exited = || {
        let flags = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        waitid(WaitId::Pid(pid), flags).ok().flatten().is_some()
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    while !exited() {
        assert!(Instant::now() < deadline, "the stop reached the process");
        std::thread::sleep(Duration::from_millis(10));
    }
    drop(held);
    assert!(test_kill_process(pid).is_err(), "reaped");
    assert!(stopper.adopt(spawn()).is_none());
}

#[gpui::test]
fn input_is_ready_when_the_gateway_admits_it_without_describing_the_screen(
    cx: &mut TestAppContext,
) {
    let gate = Arc::<Gate>::default().greeting(vec![vec![0x83]]);
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    let center = on_screen(view, 0.5, 0.5);
    view.simulate_click(center, Modifiers::default());
    settle(view, |_| gate.heard().len() >= 2);
    assert_eq!(gate.heard()[0]["type"], "begin");
    close(&shell, view, &fake);
}

#[gpui::test]
fn a_drag_that_leaves_the_screen_goes_on_at_its_edge_until_the_button_comes_up(
    cx: &mut TestAppContext,
) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    let bounds = view.debug_bounds("device-pool-screen").expect("screen");
    let (left, held) = (MouseButton::Left, Modifiers::default());
    view.simulate_mouse_down(bounds.center(), left, held);
    let beside = point(bounds.right() + px(80.), bounds.center().y);
    view.simulate_mouse_move(beside, left, held);
    let below = point(bounds.right() + px(120.), bounds.bottom() + px(60.));
    view.simulate_mouse_move(below, left, held);
    settle(view, |_| gate.heard().len() >= 3);
    assert!(
        gate.heard().iter().all(|m| m["type"] != "end"),
        "leaving the screen ends no touch"
    );
    view.simulate_mouse_up(below, left, held);
    settle(view, |_| gate.heard().len() >= 4);
    let heard = gate.heard();
    let kinds: Vec<_> = heard.iter().map(|m| m["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["begin", "move", "move", "end"]);
    assert!(close_to(&heard[1]["x"], 1.) && close_to(&heard[1]["y"], 0.5));
    assert!(close_to(&heard[2]["x"], 1.) && close_to(&heard[2]["y"], 1.));
    assert!(close_to(&heard[3]["x"], 1.) && close_to(&heard[3]["y"], 1.));

    // A move with no touch, such as a drag begun elsewhere, sends nothing.
    view.simulate_mouse_move(bounds.center(), left, held);
    view.simulate_mouse_up(bounds.center(), left, held);
    view.run_until_parked();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(gate.heard().len(), 4);
    close(&shell, view, &fake);
}

#[gpui::test]
fn the_pressed_screen_takes_the_keyboard_and_lifts_held_keys_when_the_focus_leaves(
    cx: &mut TestAppContext,
) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    assert!(!focused(&shell, view));
    let center = on_screen(view, 0.5, 0.5);
    view.simulate_click(center, Modifiers::default());
    settle(view, |_| gate.heard().len() >= 2);
    assert!(focused(&shell, view));

    view.simulate_modifiers_change(Modifiers::shift());
    key_down(view, stroke("shift-a"));
    key_up(view, stroke("shift-a"));
    // Escape goes to the device and leaves Devices open.
    key_down(view, stroke("escape"));
    key_up(view, stroke("escape"));
    // Fn belongs to this computer, and a function key has no usage.
    let function = Keystroke {
        modifiers: Modifiers {
            function: true,
            ..Modifiers::default()
        },
        key: "b".into(),
        key_char: None,
    };
    key_down(view, function.clone());
    key_up(view, function);
    key_down(view, stroke("f5"));
    key_up(view, stroke("f5"));
    settle(view, |_| gate.heard().len() >= 2 + 5);
    assert!(
        live(&shell, view, |l| l.is_some()),
        "Escape stayed on the device"
    );

    // The focus goes elsewhere while Shift is still down.
    view.update(|window, cx| {
        let elsewhere = shell.read(cx).focus.clone();
        elsewhere.focus(window, cx);
    });
    settle(view, |_| gate.heard().len() >= 2 + 6);
    assert!(!focused(&shell, view));
    assert_eq!(
        keys(&gate, 2),
        [
            pressed("down", 0xe1),
            pressed("down", 0x04),
            pressed("up", 0x04),
            pressed("down", 0x29),
            pressed("up", 0x29),
            pressed("up", 0xe1),
        ]
    );
    close(&shell, view, &fake);
}

#[gpui::test]
fn leaving_the_window_ends_the_touch_and_lifts_held_keys(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    view.update(|window, _| window.activate_window());
    view.run_until_parked();
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    let center = on_screen(view, 0.5, 0.5);
    view.simulate_mouse_down(center, MouseButton::Left, Modifiers::default());
    view.simulate_modifiers_change(Modifiers::control());
    settle(view, |_| gate.heard().len() >= 2);
    view.deactivate_window();
    settle(view, |_| gate.heard().len() >= 4);
    let heard = gate.heard();
    assert_eq!(heard[0]["type"], "begin");
    assert_eq!(
        (heard[1]["type"].clone(), heard[1]["usage"].clone()),
        ("down".into(), 0xe0.into())
    );
    assert_eq!(
        (heard[2]["type"].clone(), heard[2]["usage"].clone()),
        ("up".into(), 0xe0.into())
    );
    assert_eq!(heard[3]["type"], "end");
    assert!(close_to(&heard[3]["x"], 0.5));

    // The button comes up later, with the touch already over.
    view.simulate_mouse_up(center, MouseButton::Left, Modifiers::default());
    view.run_until_parked();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(gate.heard().len(), 4);
    close(&shell, view, &fake);
}

#[gpui::test]
fn stopping_the_watch_lifts_a_held_key_before_input_closes(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    let center = on_screen(view, 0.5, 0.5);
    view.simulate_click(center, Modifiers::default());
    view.simulate_modifiers_change(Modifiers::control());
    settle(view, |_| gate.heard().len() >= 3);
    // The button keeps the focus where it was, so only the socket can lift.
    press(view, "device-pool-stop");
    assert!(live(&shell, view, |l| l.is_none()));
    settle(view, |_| gate.closed() == 1);
    assert_eq!(keys(&gate, 2), [pressed("down", 0xe0), pressed("up", 0xe0)]);
    assert_eq!(gate.last()["usage"], 0xe0);
    close(&shell, view, &fake);
}

#[gpui::test]
fn a_gateway_that_no_longer_knows_the_lease_refuses_input_and_the_lease_is_forgotten(
    cx: &mut TestAppContext,
) {
    let gate = Arc::<Gate>::default().refusing(404, UNKNOWN_LEASE);
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, |view| leases(&shell, view) == 0);
    assert!(live(&shell, view, |l| l.is_none()));
    assert_eq!(message(&shell, view), Some(Err(LEASE_ENDED)));
    close(&shell, view, &fake);
}

#[gpui::test]
fn a_refused_token_stops_the_watch_and_keeps_the_lease(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default().refusing(401, "");
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, |view| message(&shell, view).is_some());
    assert!(live(&shell, view, |l| l.is_none()));
    assert_eq!(
        message(&shell, view),
        Some(Err("The Simlock gateway refused the agent token."))
    );
    assert_eq!(leases(&shell, view), 1);
    close(&shell, view, &fake);
}

#[gpui::test]
fn input_that_is_off_at_the_worker_leaves_the_screen_watched(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default().refusing(
        503,
        r#"{"error":{"code":"INPUT_UNAVAILABLE","message":"Worker w1 does not take input"}}"#,
    );
    let fake = Fake::local(gate.start());
    fake.stream(MJPEG, &frame(4, &jpeg()));
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, |view| {
        live(&shell, view, |l| {
            l.is_some_and(|l| l.picture.is_some() && matches!(l.input, InputState::Off(_)))
        })
    });
    let why = live(&shell, view, |l| match l.unwrap().input {
        InputState::Off(why) => why,
        _ => "",
    });
    assert!(why.contains("takes no input"), "{why}");
    assert_eq!(
        live(&shell, view, |l| l.map(|l| l.stage)),
        Some(Stage::Video)
    );
    close(&shell, view, &fake);
}

#[gpui::test]
fn a_stream_refused_for_an_unknown_lease_ends_the_watch_and_the_lease(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    let head = "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\n\r\n";
    fake.stream(head, UNKNOWN_LEASE.as_bytes());
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, |view| leases(&shell, view) == 0);
    assert!(live(&shell, view, |l| l.is_none()));
    assert_eq!(message(&shell, view), Some(Err(LEASE_ENDED)));
    assert_eq!(fake.count("agent screenshot"), 0);
    settle(view, |_| gate.all_closed());
}

#[gpui::test]
fn a_stream_route_that_is_off_shows_screenshots_and_keeps_the_lease(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    let head = "HTTP/1.1 404 Not Found\r\ncontent-type: application/json\r\n\r\n";
    let body = r#"{"error":{"code":"UNKNOWN_DEVICE","message":"This path names no stream"}}"#;
    fake.stream(head, body.as_bytes());
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    assert_eq!(
        live(&shell, view, |l| l.map(|l| l.stage)),
        Some(Stage::Stills(NOT_STREAMED))
    );
    assert!(fake.count("agent screenshot") >= 1);
    assert_eq!(leases(&shell, view), 1);
    close(&shell, view, &fake);
}

#[gpui::test]
fn an_mjpeg_stream_framed_as_simlock_s_capture_sends_it_is_drawn(cx: &mut TestAppContext) {
    let gate = Arc::<Gate>::default();
    let fake = Fake::local(gate.start());
    let head = "HTTP/1.1 200 OK\r\ncontent-type: application/vnd.simlock.stream+mjpeg\r\n\r\n";
    let mut body = frame(5, br#"{"codec":"mjpeg","width":18,"height":32,"fps":30}"#);
    body.extend(frame(6, b""));
    body.extend(frame(3, &jpeg()));
    fake.stream(head, &body);
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, ready(&shell));
    assert_eq!(
        live(&shell, view, |l| l
            .map(|l| (l.stage, l.picture.as_ref().map(|p| p.size)))),
        Some((Stage::Video, Some((18, 32))))
    );
    assert_eq!(fake.count("agent screenshot"), 0);
    close(&shell, view, &fake);
}

#[gpui::test]
fn a_sideways_ios_screen_is_turned_and_a_press_lands_in_its_upright_frame(cx: &mut TestAppContext) {
    let sideways = r#"{"width":18,"height":32,"orientation":"landscape_left"}"#;
    let gate = Arc::<Gate>::default().greeting(vec![vec![0x83], tagged(0x82, sideways)]);
    let fake = Fake::local(gate.start());
    // Screenshots keep coming, so one arrives after the socket described the screen.
    let mut body = frame(1, RECORD);
    body.extend(frame(2, &[0, 2, 0x65, 0x88]));
    fake.stream(H264, &body);
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, |view| {
        live(&shell, view, |l| {
            l.is_some_and(|l| {
                l.input == InputState::Ready
                    && l.picture.as_ref().is_some_and(|p| p.size == (32, 18))
            })
        })
    });
    let at = on_screen(view, 0.2, 0.9);
    view.simulate_click(at, Modifiers::default());
    settle(view, |_| gate.heard().len() >= 2);
    let heard = gate.heard();
    let begin = &heard[0];
    assert_eq!(begin["type"], "begin");
    assert!(
        close_to(&begin["x"], 0.9) && close_to(&begin["y"], 0.8),
        "{begin}"
    );
    close(&shell, view, &fake);
}

#[test]
fn only_an_upright_ios_framebuffer_turns_and_a_point_on_it_maps_back() {
    let screen = |orientation, width, height| Screen {
        width,
        height,
        orientation,
    };
    let ios = |orientation| Turn::of(Platform::Ios, &screen(orientation, 1179., 2556.));
    assert_eq!(ios(Orientation::Portrait), Turn::Upright);
    assert_eq!(ios(Orientation::LandscapeLeft), Turn::Clockwise);
    assert_eq!(ios(Orientation::LandscapeRight), Turn::Anticlockwise);
    assert_eq!(ios(Orientation::UpsideDown), Turn::Half);
    // A framebuffer that is already wide, and Android, which turns its own.
    let wide = screen(Orientation::LandscapeLeft, 2556., 1179.);
    assert_eq!(Turn::of(Platform::Ios, &wide), Turn::Upright);
    let android = screen(Orientation::LandscapeLeft, 1080., 2400.);
    assert_eq!(Turn::of(Platform::Android, &android), Turn::Upright);

    // A marked pixel's place on the turned picture maps back to where it was.
    let mut upright = RgbImage::new(4, 8);
    upright.put_pixel(1, 2, Rgb([255, 0, 0]));
    for turn in Turn::ALL {
        let turned = turn
            .apply(DynamicImage::ImageRgb8(upright.clone()))
            .to_rgb8();
        let (x, y, _) = turned
            .enumerate_pixels()
            .find(|(_, _, pixel)| pixel[0] == 255)
            .expect("marked");
        let at = (
            (x as f32 + 0.5) / turned.width() as f32,
            (y as f32 + 0.5) / turned.height() as f32,
        );
        let (rx, ry) = turn.raw(at);
        assert!(
            (rx - 1.5 / 4.).abs() < 1e-5 && (ry - 2.5 / 8.).abs() < 1e-5,
            "{turn:?} put it at {at:?}, which maps to {:?}",
            (rx, ry)
        );
    }
}
