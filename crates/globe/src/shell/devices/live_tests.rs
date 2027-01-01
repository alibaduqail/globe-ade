//! Watching a leased device as the owner does, against a stand-in `curl`,
//! `agent-device` and `ffmpeg`, and a real input socket on this computer. No
//! gateway, device or credential is real.
use super::frames::tests::{RECORD, frame};
use super::{Event, InputState, Live, NO_FFMPEG, Stage, Stopper};
use crate::shell::{
    Panel, Shell,
    devices::{
        service::sdk_command,
        simlock::tests::{Fake, TOKEN},
    },
    tests::{click, setup},
};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use image::DynamicImage;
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
#[derive(Clone, Default)]
struct Gate {
    opened: Arc<Mutex<Vec<String>>>,
    heard: Arc<Mutex<Vec<serde_json::Value>>>,
    closed: Arc<AtomicUsize>,
    /// A close the gateway sends next, as when Simlock ends the lease.
    end: Arc<Mutex<Option<(u16, &'static str)>>>,
}

impl Gate {
    /// Serves a few sockets on a free port and returns the port.
    fn start(&self) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
        let port = listener.local_addr().expect("address").port();
        let gate = self.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().take(4).flatten() {
                let gate = gate.clone();
                std::thread::spawn(move || gate.serve(stream));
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
            let bearer = format!("Bearer {TOKEN}");
            let sent = request
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok());
            if sent != Some(bearer.as_str()) {
                let refused: ErrorResponse = tungstenite::http::Response::builder()
                    .status(401)
                    .body(None)
                    .unwrap();
                return Err(refused);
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
        let mut screen = vec![0x82];
        screen.extend(br#"{"width":18,"height":32,"orientation":"portrait"}"#);
        let greeted = socket.send(Message::binary(vec![0x83])).is_ok()
            && socket.send(Message::binary(screen)).is_ok()
            && poll
                .set_read_timeout(Some(Duration::from_millis(20)))
                .is_ok();
        while greeted {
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
        self.closed.fetch_add(1, Ordering::Relaxed);
    }
}

/// Runs the app until `done` holds. Workers run on their own threads, so this
/// waits for them in short steps.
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

#[gpui::test]
fn a_watched_device_shows_its_screen_and_takes_touches_and_text_until_devices_closes(
    cx: &mut TestAppContext,
) {
    let gate = Gate::default();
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
    let gate = Gate::default();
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
    let gate = Gate::default();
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
    let gate = Gate::default();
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
    let gate = Gate::default();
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
    let gate = Gate::default();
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

#[gpui::test]
fn ffmpeg_turns_an_h264_screen_into_pictures(cx: &mut TestAppContext) {
    let gate = Gate::default();
    let fake = Fake::local(gate.start()).decoding();
    let mut body = frame(1, RECORD);
    body.extend(frame(2, &[0, 2, 0x65, 0x88]));
    fake.stream(H264, &body);
    let (_dir, shell, view) = open(cx, &fake);
    press(view, "device-pool-lease-0");
    press(view, "device-pool-live-0");
    settle(view, |view| {
        live(&shell, view, |l| {
            l.is_some_and(|l| l.picture.as_ref().is_some_and(|p| p.size == (4, 6)))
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
