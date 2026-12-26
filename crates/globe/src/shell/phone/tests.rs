//! Phone access in the real app: the page, a phone on a real socket and a
//! stand-in for `tailscale`.

use super::{Control, Fake, Link, Pairing, Problem, Running, Squares, explain};
use crate::{
    shell::{Shell, Startup},
    spaces::{Project, Settings},
    theme::Theme,
};
use async_tungstenite::tungstenite::{self, Message, WebSocket};
use gpui::{AppContext, Entity, Modifiers, TestAppContext, VisualTestContext, px, size};
use serde_json::{Value, json};
use std::{collections::HashSet, fs, net::TcpStream, path::PathBuf, time::Duration};

/// The address Tailscale serves, which every request through it names.
const ADDRESS: &str = "studio.tail-net.ts.net:8790";

/// A computer with one project, settings of its own and a fake Tailscale.
struct Computer {
    dir: tempfile::TempDir,
}

impl Computer {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir(&root).unwrap();
        Settings {
            projects: vec![Project {
                root: root.canonicalize().unwrap(),
                theme: Theme::for_space(0),
                profile: Default::default(),
                last_thread: None,
                groups: Default::default(),
                used_ms: 0,
                instructions: None,
            }],
            ..Default::default()
        }
        .save(&dir.path().join("spaces.json"))
        .unwrap();
        let program = dir.path().join("tailscale");
        let fake = include_str!("../../../../globe-remote/tests/fake-tailscale.sh");
        globe_testing::script(&program, fake);
        let computer = Self { dir };
        computer.status("Running", &json!({"https": null}));
        computer
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn status(&self, state: &str, capabilities: &Value) {
        let status = json!({"BackendState": state, "Self": {
            "DNSName": "studio.tail-net.ts.net.", "CapMap": capabilities,
        }});
        fs::write(self.file("status.json"), status.to_string()).unwrap();
    }

    /// Where the handler on our port sends to, if there is one.
    fn served(&self) -> Option<String> {
        let text = fs::read_to_string(self.file("serve.json")).ok()?;
        let config: Value = serde_json::from_str(&text).unwrap();
        let proxy = &config["Web"][ADDRESS]["Handlers"]["/"]["Proxy"];
        proxy.as_str().map(str::to_owned)
    }

    /// Starts the app on this computer, as a launch does.
    fn open<'a>(&self, cx: &'a mut TestAppContext) -> (Entity<Shell>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(crate::initialize);
        cx.update(|cx| cx.set_global(Fake(self.file("tailscale"))));
        let startup = Startup::begin(Some(self.file("spaces.json")));
        let mut shell = None;
        let (_, view) = cx.add_window_view(|window, cx| {
            let made = cx.new(|cx| Shell::new(startup, window, cx));
            shell = Some(made.clone());
            gpui_component::Root::new(made, window, cx)
        });
        view.simulate_resize(size(px(1100.), px(900.)));
        settle(view);
        (shell.unwrap(), view)
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing {selector}"))
        .center();
    cx.simulate_click(at, Modifiers::default());
    settle(cx);
}

/// Waits for phone access, which runs on a thread of its own, to do what was
/// asked and for the page to hear of it.
fn settle(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    let phone = cx.read(|cx| cx.try_global::<Running>().map(|phone| phone.0.clone()));
    if let Some(phone) = phone {
        phone.sync();
    }
    cx.run_until_parked();
}

/// Settles until `done`, for what phone access does by itself.
fn settle_until(cx: &mut VisualTestContext, done: impl Fn(&mut VisualTestContext) -> bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !done(cx) {
        assert!(std::time::Instant::now() < deadline, "not done after 20 s");
        std::thread::sleep(Duration::from_millis(20));
        settle(cx);
    }
}

fn show_page(cx: &mut VisualTestContext) {
    click(cx, "settings");
    click(cx, "phone");
}

/// The port the listener has, if there is one.
fn port(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<u16> {
    cx.read(|cx| shell.read(cx).phone.read(cx).status.port)
}

fn ready(shell: &Entity<Shell>, cx: &VisualTestContext) -> bool {
    cx.read(
        |cx| matches!(&shell.read(cx).phone.read(cx).status.link, Link::Ready(a) if a == ADDRESS),
    )
}

fn problem(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<Problem> {
    cx.read(|cx| match shell.read(cx).phone.read(cx).status.link {
        Link::Problem(problem) => Some(problem),
        _ => None,
    })
}

/// The code on screen, if the listener still takes it.
fn live_code(shell: &Entity<Shell>, cx: &VisualTestContext) -> Option<String> {
    cx.read(|cx| {
        let Control::Here(phone) = &shell.read(cx).phone.read(cx).control else {
            return None;
        };
        phone.listener()?.code().map(|offer| offer.code)
    })
}

/// Reads a drawn code back, as a camera would.
fn decode(squares: &Squares) -> String {
    const SCALE: usize = 4;
    let dark: HashSet<(usize, usize)> = squares.dark.iter().copied().collect();
    let side = squares.side * SCALE;
    let mut image = rqrr::PreparedImage::prepare_from_greyscale(side, side, |x, y| {
        match dark.contains(&(x / SCALE, y / SCALE)) {
            true => 0,
            false => 255,
        }
    });
    let grids = image.detect_grids();
    assert_eq!(grids.len(), 1);
    grids[0].decode().unwrap().1
}

struct Phone(WebSocket<TcpStream>);

impl Phone {
    /// Connects as a request that came through `tailscale serve` does.
    fn connect(port: u16) -> Self {
        let stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .unwrap();
        let url = format!("ws://{ADDRESS}/ws");
        let (socket, _) = tungstenite::client(url, stream).unwrap();
        let mut phone = Self(socket);
        assert_eq!(phone.next().unwrap()["type"], "hello");
        phone
    }

    /// Nothing once the computer has closed the connection.
    fn next(&mut self) -> Option<Value> {
        loop {
            match self.0.read() {
                Ok(Message::Text(text)) => return Some(serde_json::from_str(&text).unwrap()),
                Ok(Message::Close(_)) | Err(_) => return None,
                Ok(_) => {}
            }
        }
    }

    fn ask(&mut self, mut message: Value) -> Value {
        message["id"] = "00000000-0000-4000-8000-000000000001".into();
        self.0.send(Message::text(message.to_string())).unwrap();
        self.next().expect("a reply")
    }
}

#[gpui::test]
fn a_phone_is_paired_and_removed_from_the_page(cx: &mut TestAppContext) {
    let computer = Computer::new();
    let (shell, cx) = computer.open(cx);
    show_page(cx);
    // Off until the switch: nothing listens and Tailscale is not asked.
    assert_eq!(port(&shell, cx), None);
    assert!(!computer.file("calls").exists());
    assert!(cx.debug_bounds("pair-phone").is_none());

    click(cx, "phone-switch");
    assert!(ready(&shell, cx));
    let port = port(&shell, cx).unwrap();
    assert_eq!(computer.served(), Some(format!("http://127.0.0.1:{port}")));

    click(cx, "pair-phone");
    assert!(cx.debug_bounds("pair-qr").is_some());
    let (code, scanned) = cx.read(|cx| {
        let (code, squares) = shell.read(cx).phone.read(cx).squares.as_ref().unwrap();
        (code.clone(), decode(squares))
    });
    assert_eq!(scanned, format!("https://{ADDRESS}/pair#code={code}"));

    let mut phone = Phone::connect(port);
    let pair = json!({"op": "pair", "protocol": 1, "code": code, "name": "Test phone"});
    let paired = phone.ask(pair);
    assert_eq!(paired["result"]["kind"], "paired", "{paired}");
    settle(cx);
    cx.read(|cx| {
        let pairing = &shell.read(cx).phone.read(cx).status.pairing;
        assert!(matches!(pairing, Pairing::Paired(name) if name == "Test phone"));
    });
    assert!(cx.debug_bounds("pair-qr").is_none());

    // Removing asks once more.
    click(cx, "remove-phone-0");
    click(cx, "keep-phone-0");
    assert!(cx.debug_bounds("confirm-remove-0").is_none());
    click(cx, "remove-phone-0");
    click(cx, "confirm-remove-0");
    let farewell = phone.next().unwrap();
    assert_eq!(farewell["error"]["code"], "device_removed", "{farewell}");
    assert_eq!(phone.next(), None);
    assert!(cx.debug_bounds("phone-device-0").is_none());

    click(cx, "phone-switch");
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err());
    assert_eq!(computer.served(), None);
    assert!(cx.debug_bounds("pair-phone").is_none());
}

#[gpui::test]
fn the_page_names_the_phone_that_signed_codex_in(cx: &mut TestAppContext) {
    let computer = Computer::new();
    let (shell, cx) = computer.open(cx);
    show_page(cx);
    click(cx, "phone-switch");
    let codex = computer.file("codex");
    let fake = include_str!("../../../../globe-remote/tests/fake-codex.sh");
    globe_testing::script(&codex, fake);
    fs::write(computer.file("codex.approved"), "").unwrap();
    let port = port(&shell, cx).unwrap();
    let code = cx.read(|cx| {
        let listener = cx.global::<Running>().0.listener().unwrap();
        listener.use_codex(codex);
        listener.new_code().code
    });
    let mut phone = Phone::connect(port);
    phone.ask(json!({"op": "pair", "protocol": 1, "code": code, "name": "Test phone"}));
    settle(cx);
    let asked = |cx: &VisualTestContext| cx.read(|cx| cx.global::<crate::models::Catalog>().asked);
    let before = asked(cx);
    assert!(cx.debug_bounds("phone-codex").is_none());

    let mut action = "login";
    while phone.ask(json!({"op": "codex_account", "action": action}))["result"]["state"]
        != "chatgpt"
    {
        action = "poll";
        std::thread::sleep(Duration::from_millis(5));
    }
    settle(cx);
    assert!(cx.debug_bounds("phone-codex").is_some());
    cx.read(|cx| {
        let codex = &shell.read(cx).phone.read(cx).status.codex;
        assert_eq!(codex.as_ref().unwrap().phone, "Test phone");
    });
    // Once: the pairing and the removal of a phone don't ask again.
    assert_eq!(asked(cx), before + 1);
    click(cx, "remove-phone-0");
    click(cx, "confirm-remove-0");
    assert_eq!(asked(cx), before + 1);
    assert!(cx.debug_bounds("phone-codex").is_some());
    // Whoever comes back after it was switched off still sees it.
    click(cx, "phone-switch");
    assert!(cx.debug_bounds("phone-codex").is_some());
}

#[gpui::test]
fn a_code_does_not_outlive_the_part_that_shows_it(cx: &mut TestAppContext) {
    let computer = Computer::new();
    let (shell, cx) = computer.open(cx);
    show_page(cx);
    click(cx, "phone-switch");
    for leave in ["pair-done", "appearance", "done"] {
        click(cx, "pair-phone");
        assert!(live_code(&shell, cx).is_some());
        click(cx, leave);
        assert_eq!(live_code(&shell, cx), None, "after {leave}");
        match leave {
            "appearance" => click(cx, "phone"),
            "done" => show_page(cx),
            _ => {}
        }
    }

    click(cx, "pair-phone");
    cx.read(|cx| {
        let Control::Here(phone) = &shell.read(cx).phone.read(cx).control else {
            panic!("phone access isn't here");
        };
        phone.listener().unwrap().advance(Duration::from_secs(301));
    });
    settle_until(cx, |cx| {
        cx.read(|cx| matches!(shell.read(cx).phone.read(cx).status.pairing, Pairing::Ended))
    });
    assert!(cx.debug_bounds("pair-qr").is_none());
}

#[gpui::test]
fn each_thing_in_the_way_has_its_own_next_step(cx: &mut TestAppContext) {
    let computer = Computer::new();
    let (shell, cx) = computer.open(cx);
    show_page(cx);
    computer.status("NeedsLogin", &json!({"https": null}));
    click(cx, "phone-switch");

    let theirs = json!({"TCP": {"8790": {"HTTPS": true}}, "Web": {ADDRESS: {
        "Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}}}});
    let mut public = theirs.clone();
    public["AllowFunnel"] = json!({ADDRESS: true});
    let ready_status = || computer.status("Running", &json!({"https": null}));
    let serves = |config: &Value| {
        fs::write(computer.file("serve.json"), config.to_string()).unwrap();
    };
    let mut steps = HashSet::new();
    let mut shows = |cx: &mut VisualTestContext, expected: Problem| {
        assert_eq!(problem(&shell, cx), Some(expected));
        assert!(cx.debug_bounds("phone-retry").is_some());
        assert!(cx.debug_bounds("pair-phone").is_none());
        assert!(
            steps.insert(explain(expected).1),
            "{expected:?} repeats a step"
        );
    };
    shows(cx, Problem::NotSignedIn);
    computer.status("Stopped", &json!({"https": null}));
    click(cx, "phone-retry");
    shows(cx, Problem::NotRunning);
    computer.status("Running", &json!({}));
    click(cx, "phone-retry");
    shows(cx, Problem::HttpsOff);
    ready_status();
    let denied = "Access denied: serve config denied";
    fs::write(computer.file("serve-fails"), denied).unwrap();
    click(cx, "phone-retry");
    shows(cx, Problem::PermissionDenied);
    fs::remove_file(computer.file("serve-fails")).unwrap();
    fs::write(computer.file("serve-ignored"), "").unwrap();
    click(cx, "phone-retry");
    shows(cx, Problem::Failed);
    fs::remove_file(computer.file("serve-ignored")).unwrap();
    serves(&theirs);
    click(cx, "phone-retry");
    shows(cx, Problem::PortInUse);
    assert_eq!(computer.served().as_deref(), Some("http://127.0.0.1:3000"));
    serves(&public);
    click(cx, "phone-retry");
    shows(cx, Problem::Funnel);

    // Nothing that is not ours is touched, by turning off either.
    click(cx, "phone-switch");
    let left = fs::read_to_string(computer.file("serve.json")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&left).unwrap(), public);

    serves(&json!({}));
    click(cx, "phone-switch");
    assert!(ready(&shell, cx));
}

#[gpui::test]
fn it_connects_by_itself_once_tailscale_runs(cx: &mut TestAppContext) {
    let computer = Computer::new();
    computer.status("Stopped", &json!({"https": null}));
    fs::write(computer.file("phone-access.json"), r#"{"on":true}"#).unwrap();
    let (shell, cx) = computer.open(cx);
    assert_eq!(problem(&shell, cx), Some(Problem::NotRunning));
    computer.status("Running", &json!({"https": null}));
    settle_until(cx, |cx| ready(&shell, cx));
    let port = port(&shell, cx).unwrap();
    assert_eq!(computer.served(), Some(format!("http://127.0.0.1:{port}")));
    // The page was never opened, and a phone gets in.
    Phone::connect(port);
}

#[gpui::test]
fn a_failure_that_passes_shuts_no_phone_out(cx: &mut TestAppContext) {
    let computer = Computer::new();
    let (shell, cx) = computer.open(cx);
    show_page(cx);
    click(cx, "phone-switch");
    let port = port(&shell, cx).unwrap();
    let check_again = |cx: &mut VisualTestContext| {
        click(cx, "appearance");
        click(cx, "phone");
    };

    // The page looks again as it opens, and Tailscale stumbles once. A phone
    // that is in stays in.
    let mut phone = Phone::connect(port);
    fs::write(computer.file("fail-once"), "it broke").unwrap();
    check_again(cx);
    assert!(!computer.file("fail-once").exists());
    let wrong = json!({"op": "pair", "protocol": 1, "code": "wrong", "name": "Test phone"});
    assert!(phone.ask(wrong)["error"].is_object());
    settle_until(cx, |cx| ready(&shell, cx));

    // Twice in a row is no stumble. It still comes back by itself.
    fs::write(computer.file("fail"), "it broke").unwrap();
    check_again(cx);
    settle_until(cx, |cx| problem(&shell, cx) == Some(Problem::Failed));
    fs::remove_file(computer.file("fail")).unwrap();
    settle_until(cx, |cx| ready(&shell, cx));
    Phone::connect(port);

    // An open Funnel is never given a second look.
    let public = json!({"AllowFunnel": {ADDRESS: true}});
    fs::write(computer.file("serve.json"), public.to_string()).unwrap();
    check_again(cx);
    assert_eq!(problem(&shell, cx), Some(Problem::Funnel));
}

#[gpui::test]
fn it_connects_by_itself_once_tailscale_is_signed_in(cx: &mut TestAppContext) {
    let computer = Computer::new();
    computer.status("NeedsLogin", &json!({"https": null}));
    fs::write(computer.file("phone-access.json"), r#"{"on":true}"#).unwrap();
    let (shell, cx) = computer.open(cx);
    assert_eq!(problem(&shell, cx), Some(Problem::NotSignedIn));
    computer.status("Running", &json!({"https": null}));
    settle_until(cx, |cx| ready(&shell, cx));
}

#[gpui::test]
fn without_tailscale_the_page_says_to_install_it(cx: &mut TestAppContext) {
    let computer = Computer::new();
    fs::remove_file(computer.file("tailscale")).unwrap();
    let (shell, cx) = computer.open(cx);
    show_page(cx);
    click(cx, "phone-switch");
    assert_eq!(problem(&shell, cx), Some(Problem::NotInstalled));
    click(cx, "phone-switch");
    assert_eq!(port(&shell, cx), None);
}

#[gpui::test]
fn quitting_takes_the_handler_down_and_a_restart_puts_it_back(cx: &mut TestAppContext) {
    let computer = Computer::new();
    let (first, view) = computer.open(cx);
    show_page(view);
    click(view, "phone-switch");
    let old = port(&first, view).unwrap();
    view.update(|_, cx| first.update(cx, |shell, cx| shell.shutdown(cx)));
    assert!(TcpStream::connect(("127.0.0.1", old)).is_err());
    assert_eq!(computer.served(), None);

    let (second, view) = computer.open(cx);
    assert!(ready(&second, view));
    let new = port(&second, view).unwrap();
    assert_eq!(computer.served(), Some(format!("http://127.0.0.1:{new}")));
}

#[gpui::test]
fn a_handler_left_by_a_crash_is_repaired(cx: &mut TestAppContext) {
    let computer = Computer::new();
    // Another program has the port that Globe used before it crashed.
    let holder = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let old = holder.local_addr().unwrap().port();
    let left = json!({"TCP": {"8790": {"HTTPS": true}}, "Web": {ADDRESS: {
        "Handlers": {"/": {"Proxy": format!("http://127.0.0.1:{old}")}}}}});
    fs::write(computer.file("serve.json"), left.to_string()).unwrap();
    let saved = json!({"on": true, "ports": [old]});
    fs::write(computer.file("phone-access.json"), saved.to_string()).unwrap();

    let (shell, cx) = computer.open(cx);
    assert!(ready(&shell, cx));
    let new = port(&shell, cx).unwrap();
    assert_eq!(computer.served(), Some(format!("http://127.0.0.1:{new}")));
}

#[gpui::test]
fn a_handler_that_could_not_be_removed_goes_at_the_next_start(cx: &mut TestAppContext) {
    let computer = Computer::new();
    let (first, view) = computer.open(cx);
    show_page(view);
    click(view, "phone-switch");
    let port_before = port(&first, view).unwrap();
    fs::write(computer.file("fail"), "it broke").unwrap();
    click(view, "phone-switch");
    // Phones are cut off whatever Tailscale does, and the page says what is left.
    assert!(TcpStream::connect(("127.0.0.1", port_before)).is_err());
    view.read(|cx| assert!(first.read(cx).phone.read(cx).status.notice.is_some()));
    assert!(computer.served().is_some());
    view.update(|_, cx| first.update(cx, |shell, cx| shell.shutdown(cx)));

    fs::remove_file(computer.file("fail")).unwrap();
    let (second, view) = computer.open(cx);
    assert_eq!(port(&second, view), None, "it was turned off");
    assert_eq!(computer.served(), None);
}

#[gpui::test]
fn a_listener_that_cannot_start_does_not_stop_the_app(cx: &mut TestAppContext) {
    let computer = Computer::new();
    // A file where the folder for paired phones goes.
    fs::write(computer.file("phone"), "").unwrap();
    fs::write(computer.file("phone-access.json"), r#"{"on":true}"#).unwrap();
    let (shell, cx) = computer.open(cx);
    assert!(cx.debug_bounds("composer").is_some());
    show_page(cx);
    cx.read(|cx| {
        let phone = shell.read(cx).phone.read(cx);
        assert!(matches!(phone.status.link, Link::Broken(_)));
    });
    fs::remove_file(computer.file("phone")).unwrap();
    click(cx, "phone-retry");
    assert!(ready(&shell, cx));
}
