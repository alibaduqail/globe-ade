//! Pictures of Globe Connect in every state, drawn off screen with the real
//! fonts and renderer. It needs no account and no relay:
//!
//! CONNECT_PICTURES=<folder> cargo test -p globe --lib pictures -- --ignored
//!
//! CONNECT_WIDTH and CONNECT_HEIGHT change the size of the window.

use super::tests::{asking, compare, device, joined, request, state};
use crate::shell::{Panel, Shell};
use globe_connect::list::Kind;
use globe_host::connect::{Device, Fix, Request, State, Status};
use gpui::{AppContext as _, HeadlessAppContext, px, size};
use std::{path::PathBuf, sync::Arc};

fn scenes() -> Vec<(&'static str, Status)> {
    let trouble = |why: &str, fix| {
        state(State::Trouble {
            why: why.into(),
            fix,
        })
    };
    let code = Some("123456".to_owned());
    let removing = Device {
        removing: true,
        ..device("Old phone", None)
    };
    let family = joined(vec![
        Device {
            kind: Kind::Phone,
            connected: true,
            let_in: vec!["Laptop".into(), "Box".into()],
            ..device("Phone", Some("mac"))
        },
        device("Laptop", Some("Phone")),
        Device {
            kind: Kind::Server,
            online: false,
            ..device("Box", Some("Phone"))
        },
        removing,
    ]);
    let long = |n: usize| Device {
        name: format!("{n:02}{}", " Long name".repeat(6)),
        added_by: Some("W".repeat(64)),
        ..device(&n.to_string(), None)
    };
    let asks = |one: Request| Status {
        requests: vec![one],
        ..family.clone()
    };
    let open = Request {
        open: true,
        ..request(1)
    };
    let shown = Request {
        code: code.clone(),
        ..open.clone()
    };
    vec![
        ("00-not-set-up", Status::default()),
        ("25-asks-name", family.clone()),
        (
            "01-signed-out",
            Status {
                who: None,
                notice: Some(
                    "The other device refused. Sign in again if that was a mistake.".into(),
                ),
                ..state(State::SignedOut)
            },
        ),
        (
            "02-signing-in",
            Status {
                who: None,
                ..state(State::SigningIn {
                    link: format!(
                        "http://localhost:8797/sign-in?c={}&name=Mac",
                        "a".repeat(43)
                    ),
                })
            },
        ),
        ("03-waiting", state(State::Waiting)),
        ("04-start-again", state(State::Waiting)),
        ("05-compare", compare(1, "123456")),
        (
            "06-confirmed",
            state(State::Confirmed {
                code: "123456".into(),
                by: Some("Phone".into()),
            }),
        ),
        (
            "07-off",
            Status {
                state: State::Off,
                ..family.clone()
            },
        ),
        (
            "08-connecting",
            Status {
                state: State::Connecting,
                ..family.clone()
            },
        ),
        ("09-on", family.clone()),
        ("10-remove", family.clone()),
        ("11-leave", family.clone()),
        ("12-delete", family.clone()),
        (
            "13-trouble-wait",
            trouble(
                "Globe can’t reach Globe Connect. Check this computer’s internet connection. Globe goes on trying.",
                Fix::Wait,
            ),
        ),
        (
            "14-trouble-update",
            trouble(
                "One of your devices has a newer Globe. Update Globe here, so that they can connect again.",
                Fix::Update,
            ),
        ),
        (
            "15-trouble-join-again",
            trouble(
                "This computer isn’t in your account any more. The account may have been deleted or started again. Sign in again.",
                Fix::JoinAgain,
            ),
        ),
        ("16-leaving", state(State::Leaving)),
        ("17-forty", joined((0..40).map(long).collect())),
        ("18-asks", asks(request(1))),
        (
            "19-asks-long",
            asks(Request {
                name: "W".repeat(64),
                ..request(1)
            }),
        ),
        ("20-sheet-waiting", asks(open.clone())),
        ("21-sheet-code", asks(shown.clone())),
        (
            "22-sheet-long",
            asks(Request {
                name: "W".repeat(64),
                ..shown.clone()
            }),
        ),
        (
            "23-sheet-approved",
            asks(Request {
                approved: true,
                device: "Phone".into(),
                ..shown
            }),
        ),
        ("24-sheet-lost", family.clone()),
    ]
}

#[test]
#[ignore = "writes pictures"]
fn pictures() {
    let Ok(out) = std::env::var("CONNECT_PICTURES").map(PathBuf::from) else {
        return;
    };
    std::fs::create_dir_all(&out).unwrap();
    let side = |name: &str, usual: f32| {
        let set = std::env::var(name).ok().and_then(|set| set.parse().ok());
        px(set.unwrap_or(usual))
    };
    let view = size(side("CONNECT_WIDTH", 1100.), side("CONNECT_HEIGHT", 900.));
    let mut cx = HeadlessAppContext::with_platform(
        Arc::new(gpui_platform_apple::AppleTextSystem::new()),
        Arc::new(()),
        gpui_platform::current_headless_renderer,
    );
    cx.allow_parking();
    cx.update(crate::initialize);
    for (name, status) in scenes() {
        let mut made = None;
        let window = cx.open_window(view, |window, cx| {
            let shell = cx.new(|cx| Shell::open(None, window, cx));
            made = Some(shell.clone());
            cx.new(|cx| gpui_component::Root::new(shell, window, cx))
        });
        let (window, shell) = (window.unwrap().into(), made.unwrap());
        let mut draw =
            |act: &mut dyn FnMut(&mut Shell, &mut gpui::Window, &mut gpui::Context<Shell>)| {
                cx.update_window(window, |_, window, cx| {
                    shell.update(cx, |shell, cx| act(shell, window, cx));
                })
                .unwrap();
                cx.run_until_parked();
            };
        draw(&mut |shell, window, cx| {
            shell.welcome = None;
            // One is looked at from a chat.
            if name != "19-asks-long" {
                shell.open_settings(window, cx);
                shell.select_panel(Panel::Phone, window, cx);
            }
            let first = match name {
                "24-sheet-lost" => asking(request(1)),
                _ => status.clone(),
            };
            shell
                .connect
                .update(cx, |connect, cx| connect.report(first, cx));
        });
        draw(&mut |shell, window, cx| {
            if name.contains("sheet") {
                let device = match name {
                    "23-sheet-approved" => "Phone",
                    _ => "phone",
                };
                shell
                    .asking
                    .update(cx, |asking, cx| asking.look(device, window, cx));
            }
            shell.connect.update(cx, |connect, cx| {
                connect.report(status.clone(), cx);
                let question = match name {
                    "04-start-again" => super::Question::StartAgain,
                    "10-remove" => super::Question::Remove("Phone".into(), 7),
                    "11-leave" => super::Question::Leave,
                    "12-delete" => super::Question::Delete,
                    _ => return,
                };
                connect.put(Some(question), cx);
            });
        });
        if name == "25-asks-name" {
            draw(&mut |shell, window, cx| shell.hear_name(None, None, window, cx));
        }
        let picture = cx.capture_screenshot(window).unwrap();
        picture.save(out.join(format!("{name}.png"))).unwrap();
        cx.update_window(window, |_, window, _| window.remove_window())
            .unwrap();
    }
}
