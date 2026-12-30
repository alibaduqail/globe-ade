//! Globe Connect in the real window, against a host in this process that says
//! what a test tells it to and records what the window asks for.

use crate::shell::{
    Quit, Shell,
    host::tests::{Served, until},
};
use globe_connect::list::Kind;
use globe_host::connect::{Ask, Device, Fix, Request, State, Status};
use gpui::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px, size};
use std::sync::{Arc, Mutex};

struct Desk {
    served: Served,
    asked: Arc<Mutex<Vec<Ask>>>,
}

impl Desk {
    fn new() -> Self {
        let served = Served::new();
        let asked = Arc::<Mutex<Vec<Ask>>>::default();
        let heard = asked.clone();
        served.engine.on_window_ask(move |ask| {
            if let Ok(globe_host::Ask::Connect(ask)) = serde_json::from_value(ask) {
                heard.lock().unwrap().push(ask);
            }
        });
        Self { served, asked }
    }

    fn open<'a>(&self, cx: &'a mut TestAppContext) -> (Entity<Shell>, &'a mut VisualTestContext) {
        let (shell, cx) = self.served.open(cx);
        cx.update(|_, cx| {
            let connect = shell.read(cx).connect.clone();
            connect.update(cx, |connect, _| {
                connect.page = Some("http://localhost:8797/sign-in".into())
            });
        });
        cx.simulate_resize(size(px(1100.), px(900.)));
        // Once linked, the window wants to know how things are.
        self.wait_for(cx, &[Ask::Report]);
        (shell, cx)
    }

    /// Has the host say `status`, and waits until the window has heard it.
    fn say(&self, shell: &Entity<Shell>, cx: &mut VisualTestContext, status: &Status) {
        let message = globe_host::Say::Connect(status.clone());
        let message = serde_json::to_value(message).unwrap();
        self.served.engine.tell_window_of_host(message);
        until(cx, |cx| {
            cx.read(|cx| {
                let connect = shell.read(cx).connect.read(cx);
                connect.reported && connect.status == *status
            })
        });
    }

    /// Waits for exactly these, and forgets them.
    #[track_caller]
    fn wait_for(&self, cx: &mut VisualTestContext, asks: &[Ask]) {
        until(cx, |_| self.asked.lock().unwrap().len() >= asks.len());
        assert_eq!(std::mem::take(&mut *self.asked.lock().unwrap()), asks);
    }

    fn asked_nothing(&self) -> bool {
        self.asked.lock().unwrap().is_empty()
    }
}

#[track_caller]
fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let at = cx.debug_bounds(selector);
    let at = at.unwrap_or_else(|| panic!("missing {selector}")).center();
    cx.simulate_click(at, Modifiers::default());
    cx.run_until_parked();
}

fn shows(cx: &mut VisualTestContext, selector: &'static str) -> bool {
    cx.debug_bounds(selector).is_some()
}

fn show_page(cx: &mut VisualTestContext) {
    click(cx, "settings");
    click(cx, "phone");
}

pub(in crate::shell) fn state(state: State) -> Status {
    Status {
        state,
        who: Some("octocat".into()),
        ..Status::default()
    }
}

pub(in crate::shell) fn device(id: &str, by: Option<&str>) -> Device {
    Device {
        id: id.into(),
        name: id.into(),
        kind: Kind::Computer,
        this: false,
        connected: false,
        online: true,
        added_by: by.map(str::to_owned),
        let_in: Vec::new(),
        removing: false,
    }
}

/// All of them at once, by the list that [`joined`] shows.
fn removes(devices: &[&str]) -> Ask {
    Ask::Remove {
        devices: devices.iter().map(|id| (*id).into()).collect(),
        entries: 7,
    }
}

#[test]
fn opening_another_computer_requires_the_membership_and_device_we_saw() {
    let mut list = joined(vec![device("box", Some("mac"))]);
    let choice = super::OpenComputer::new(&list, &list.devices[1]).expect("remote computer");
    assert!(choice.current(&list));
    assert!(super::OpenComputer::new(&list, &list.devices[0]).is_none());
    list.entries += 1;
    assert!(!choice.current(&list));
    list.entries -= 1;
    list.devices[0].id = "replacement".into();
    assert!(!choice.current(&list));
    list.devices[0].id = "mac".into();
    list.devices[1].removing = true;
    assert!(!choice.current(&list));
    list.devices[1].removing = false;
    list.state = State::Off;
    assert!(!choice.current(&list));
}

pub(in crate::shell) fn joined(devices: Vec<Device>) -> Status {
    let mac = Device {
        this: true,
        ..device("mac", None)
    };
    Status {
        devices: [vec![mac], devices].concat(),
        entries: 7,
        ..state(State::On)
    }
}

pub(super) fn request(join: u64) -> Request {
    Request {
        join,
        device: "phone".into(),
        name: "Phone".into(),
        kind: Kind::Phone,
        open: false,
        code: None,
        approved: false,
    }
}

pub(super) fn asking(request: Request) -> Status {
    Status {
        requests: vec![request],
        ..joined(Vec::new())
    }
}

pub(in crate::shell) fn compare(round: u64, code: &str) -> Status {
    state(State::Compare {
        round,
        code: code.into(),
        by: Some("Phone".into()),
        approved: false,
    })
}

#[gpui::test]
fn without_globe_connect_the_page_is_the_one_for_phone_access(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    show_page(cx);
    assert!(shows(cx, "phone-access") && !shows(cx, "globe-connect"));

    // It arrives while the page is open.
    desk.say(&shell, cx, &state(State::SignedOut));
    assert!(shows(cx, "globe-connect") && !shows(cx, "phone-access"));
    click(cx, "connect-tailscale");
    assert!(shows(cx, "phone-access"));
    click(cx, "connect-tailscale");
    assert!(!shows(cx, "phone-access"));

    desk.say(&shell, cx, &Status::default());
    assert!(shows(cx, "phone-access") && !shows(cx, "globe-connect"));
    let denied = Status {
        notice: Some("Globe Connect is disabled on this computer.".into()),
        ..Status::default()
    };
    desk.say(&shell, cx, &denied);
    assert!(shows(cx, "phone-access") && shows(cx, "connect-notice"));
    assert!(!shows(cx, "connect-sign-in"));
    desk.say(&shell, cx, &Status::default());
    assert!(!shows(cx, "connect-notice"));
}

#[gpui::test]
fn phone_access_unfolds_by_itself_while_it_is_on(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &state(State::SignedOut));
    show_page(cx);
    assert!(!shows(cx, "phone-access"));
    let status = globe_host::phone::Status {
        on: true,
        ..Default::default()
    };
    cx.update(|_, cx| {
        let phone = shell.read(cx).phone.clone();
        phone.update(cx, |phone, cx| phone.report(status, cx));
    });
    cx.run_until_parked();
    assert!(shows(cx, "phone-access"));
}

#[gpui::test]
fn signing_in_opens_the_browser_once_and_only_for_the_right_page(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &state(State::SignedOut));
    show_page(cx);
    click(cx, "connect-sign-in");
    desk.wait_for(cx, &[Ask::SignIn]);
    let link = "http://localhost:8797/sign-in?c=1&name=Mac";
    let signing_in = |link: &str| state(State::SigningIn { link: link.into() });
    desk.say(&shell, cx, &signing_in(link));
    assert_eq!(cx.opened_url().as_deref(), Some(link));

    click(cx, "connect-copy");
    let copied = cx.read_from_clipboard().and_then(|item| item.text());
    assert_eq!(copied.as_deref(), Some(link));
    // Nobody pressed a button for the next one.
    desk.say(&shell, cx, &signing_in("http://localhost:8797/sign-in?c=2"));
    assert_eq!(cx.opened_url().as_deref(), Some(link));
    click(cx, "connect-browser");
    let second = "http://localhost:8797/sign-in?c=2";
    assert_eq!(cx.opened_url().as_deref(), Some(second));

    click(cx, "connect-stop");
    desk.wait_for(cx, &[Ask::Cancel]);
    desk.say(&shell, cx, &state(State::SignedOut));
    click(cx, "connect-sign-in");
    desk.wait_for(cx, &[Ask::SignIn]);
    desk.say(
        &shell,
        cx,
        &signing_in("https://elsewhere.example/sign-in?c=3"),
    );
    assert_eq!(cx.opened_url().as_deref(), Some(second));
    assert!(!shows(cx, "connect-link") && !shows(cx, "connect-browser"));
    assert!(shows(cx, "connect-stop"));
}

#[gpui::test]
fn leaving_settings_cancels_a_delayed_browser_open(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &state(State::SignedOut));
    show_page(cx);
    click(cx, "connect-sign-in");
    desk.wait_for(cx, &[Ask::SignIn]);
    click(cx, "appearance");
    let link = "http://localhost:8797/sign-in?c=one";
    desk.say(&shell, cx, &state(State::SigningIn { link: link.into() }));
    assert!(cx.opened_url().is_none());
    click(cx, "phone");
    assert!(cx.opened_url().is_none());
    click(cx, "connect-browser");
    assert_eq!(cx.opened_url().as_deref(), Some(link));
}

#[gpui::test]
fn losing_the_host_retires_the_code_and_the_pending_approval(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    let with_code = Request {
        open: true,
        code: Some("123456".into()),
        ..request(1)
    };
    desk.say(&shell, cx, &asking(with_code));
    click(cx, "join-look");
    assert!(shows(cx, "join-approve") && shows(cx, "connect-code"));
    desk.served.cut();
    desk.wait_for(cx, &[Ask::Report]);
    assert!(!shows(cx, "join-sheet") && !shows(cx, "asks-to-join"));
    assert!(!shows(cx, "join-approve") && !shows(cx, "connect-code"));
    desk.say(&shell, cx, &asking(request(2)));
    click(cx, "join-look");
    desk.wait_for(cx, &[Ask::Open(2)]);
    assert!(!shows(cx, "join-approve"));
}

#[gpui::test]
fn deferring_a_request_does_not_hide_the_next_one_from_the_same_device(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &asking(request(1)));
    click(cx, "join-later");
    assert!(!shows(cx, "asks-to-join"));
    desk.say(&shell, cx, &asking(request(2)));
    click(cx, "join-look");
    desk.wait_for(cx, &[Ask::Open(2)]);
}

#[gpui::test]
fn an_approval_cannot_cross_a_change_of_code(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    let pending = |join, code: &str| {
        asking(Request {
            open: true,
            code: Some(code.into()),
            ..request(join)
        })
    };
    desk.say(&shell, cx, &pending(1, "111111"));
    click(cx, "join-look");
    let at = cx.debug_bounds("join-approve").unwrap().center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::default());
    desk.say(&shell, cx, &pending(2, "222222"));
    cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(desk.asked_nothing());
    click(cx, "join-approve");
    desk.wait_for(cx, &[Ask::Approve(2)]);
}

#[gpui::test]
fn an_answer_is_about_the_code_that_was_on_screen(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &compare(1, "111111"));
    show_page(cx);
    assert!(shows(cx, "connect-who") && shows(cx, "connect-code"));

    // The code changes between the press and the release.
    let at = cx.debug_bounds("connect-same").unwrap().center();
    cx.simulate_mouse_down(at, gpui::MouseButton::Left, Modifiers::default());
    desk.say(&shell, cx, &compare(2, "222222"));
    cx.simulate_mouse_up(at, gpui::MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(desk.asked_nothing());

    click(cx, "connect-same");
    desk.wait_for(cx, &[Ask::CodesMatch(2)]);
    click(cx, "connect-different");
    desk.wait_for(cx, &[Ask::CodesDiffer]);

    // After a code was shown, stopping asks once more.
    click(cx, "connect-stop");
    click(cx, "connect-cancel");
    assert!(shows(cx, "connect-same") && desk.asked_nothing());
    click(cx, "connect-stop");
    click(cx, "connect-confirm");
    desk.wait_for(cx, &[Ask::Cancel]);
}

#[gpui::test]
fn starting_again_asks_first_and_only_while_nobody_answers(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &state(State::Waiting));
    show_page(cx);
    click(cx, "connect-none-left");
    assert!(shows(cx, "connect-confirm") && desk.asked_nothing());
    // A device answers, so the question is over.
    desk.say(&shell, cx, &compare(1, "111111"));
    assert!(!shows(cx, "connect-confirm"));
    desk.say(&shell, cx, &state(State::Waiting));
    assert!(!shows(cx, "connect-confirm"));
    click(cx, "connect-none-left");
    click(cx, "connect-confirm");
    desk.wait_for(cx, &[Ask::StartAgain]);
}

#[gpui::test]
fn a_destructive_confirmation_belongs_to_the_displayed_account(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &joined(Vec::new()));
    show_page(cx);
    click(cx, "connect-delete");
    assert!(shows(cx, "connect-confirm"));
    desk.say(
        &shell,
        cx,
        &Status {
            who: Some("another account".into()),
            ..joined(Vec::new())
        },
    );
    assert!(!shows(cx, "connect-confirm"));
    assert!(shows(cx, "connect-delete") && desk.asked_nothing());
}

#[gpui::test]
fn every_state_shows_its_next_step(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    show_page(cx);
    let trouble = |fix| {
        state(State::Trouble {
            why: "Globe can’t reach Globe Connect.".into(),
            fix,
        })
    };
    for (status, control, asks) in [
        (state(State::Off), "connect-switch", Ask::Switch(true)),
        (
            state(State::Connecting),
            "connect-switch",
            Ask::Switch(false),
        ),
        (state(State::On), "connect-switch", Ask::Switch(false)),
        (trouble(Fix::Wait), "connect-next", Ask::Retry),
        (trouble(Fix::Update), "connect-switch", Ask::Switch(false)),
        (trouble(Fix::JoinAgain), "connect-sign-in", Ask::SignIn),
        (
            state(State::Confirmed {
                code: "123456".into(),
                by: None,
            }),
            "connect-stop",
            Ask::Cancel,
        ),
    ] {
        desk.say(&shell, cx, &status);
        assert!(shows(cx, "connect-who"), "{status:?}");
        // No button that does nothing.
        let offers = shows(cx, "connect-next") || shows(cx, "connect-sign-in");
        assert_eq!(offers, matches!(asks, Ask::Retry | Ask::SignIn));
        click(cx, control);
        if asks == Ask::Cancel {
            click(cx, "connect-confirm");
        }
        desk.wait_for(cx, &[asks]);
    }
    desk.say(&shell, cx, &state(State::Leaving));
    assert!(!shows(cx, "connect-sign-in") && !shows(cx, "connect-switch"));
    let failed = Status {
        notice: Some("The other device refused.".into()),
        ..state(State::SignedOut)
    };
    desk.say(&shell, cx, &failed);
    assert!(shows(cx, "connect-notice") && shows(cx, "connect-sign-in"));
}

#[gpui::test]
fn devices_are_removed_with_those_they_let_in(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    let removing = Device {
        removing: true,
        ..device("gone", None)
    };
    let first = Device {
        let_in: vec!["b".into()],
        ..device("a", None)
    };
    let status = joined(vec![first, device("b", Some("a")), removing]);
    desk.say(&shell, cx, &status);
    show_page(cx);
    // Neither this computer nor one that is going already.
    assert!(!shows(cx, "connect-remove-0") && !shows(cx, "connect-remove-3"));
    click(cx, "connect-remove-1");
    click(cx, "connect-cancel");
    assert!(desk.asked_nothing());
    click(cx, "connect-remove-1");
    click(cx, "connect-confirm");
    desk.wait_for(cx, &[removes(&["a"])]);
    click(cx, "connect-remove-1");
    click(cx, "connect-remove-all");
    desk.wait_for(cx, &[removes(&["a", "b"])]);
    click(cx, "connect-remove-2");
    assert!(!shows(cx, "connect-remove-all"));
    // Whoever comes while the question is open is newer than the question.
    let mut longer = status.clone();
    longer.entries += 1;
    longer.devices.push(device("c", Some("b")));
    desk.say(&shell, cx, &longer);
    click(cx, "connect-confirm");
    desk.wait_for(cx, &[removes(&["b"])]);

    click(cx, "connect-leave");
    click(cx, "connect-confirm");
    desk.wait_for(cx, &[Ask::Leave]);
    click(cx, "connect-delete");
    // A question doesn't outlive the page.
    click(cx, "appearance");
    click(cx, "phone");
    assert!(!shows(cx, "connect-confirm"));
    click(cx, "connect-delete");
    click(cx, "connect-confirm");
    desk.wait_for(cx, &[Ask::DeleteAccount]);
}

#[gpui::test]
fn forty_devices_with_long_names_fit_a_narrow_window(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    let long = |n: usize| Device {
        name: format!("{n:02}{}", "W".repeat(62)),
        added_by: Some("W".repeat(64)),
        ..device(&n.to_string(), None)
    };
    let mut status = joined((0..40).map(long).collect());
    status.who = Some("W".repeat(64));
    status.requests = vec![Request {
        name: "W".repeat(64),
        ..request(1)
    }];
    desk.say(&shell, cx, &status);
    show_page(cx);
    for width in [720., 1100.] {
        cx.simulate_resize(size(px(width), px(600.)));
        cx.run_until_parked();
        let page = cx.debug_bounds("globe-connect").unwrap();
        assert!(page.right() <= px(width), "{page:?}");
        for selector in ["connect-remove-1", "connect-remove-40", "connect-look-0"] {
            let button = cx.debug_bounds(selector).unwrap();
            assert!(button.right() <= page.right(), "{selector} at {button:?}");
        }
        let row = cx.debug_bounds("connect-device-1").unwrap();
        assert!(row.size.height < px(80.), "{row:?}");
        let card = cx.debug_bounds("asks-to-join").unwrap();
        assert!(card.left() >= px(0.) && card.right() <= px(width));
    }
    // The last one is reached by scrolling.
    let settings = cx.debug_bounds("settings-panel").unwrap();
    cx.simulate_event(gpui::ScrollEvent {
        position: settings.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-9000.))),
        ..Default::default()
    });
    cx.run_until_parked();
    click(cx, "connect-remove-40");
    let question = cx.debug_bounds("connect-device-40").unwrap();
    assert!(question.right() <= settings.right());
}

#[gpui::test]
fn a_device_asks_wherever_the_person_is_and_leaves_the_keyboard(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    let typing = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let chat = shell.read(cx).spaces[0].threads[0].clone();
            let draft = chat.update(cx, |chat, cx| chat.draft_focus(window, cx));
            draft.is_focused(window)
        })
    };
    assert!(typing(cx));
    desk.say(&shell, cx, &asking(request(1)));
    assert!(shows(cx, "asks-to-join") && typing(cx));
    // Nothing is made until the person looks.
    assert!(desk.asked_nothing());
    click(cx, "join-later");
    assert!(!shows(cx, "asks-to-join") && typing(cx));

    // It is still in the settings.
    show_page(cx);
    assert!(!shows(cx, "asks-to-join"));
    click(cx, "connect-look-0");
    desk.wait_for(cx, &[Ask::Open(1)]);
    assert!(shows(cx, "join-sheet"));
    cx.simulate_keystrokes("escape");
    cx.run_until_parked();
    desk.wait_for(cx, &[Ask::Close(1)]);
    // Only the sheet closed.
    assert!(!shows(cx, "join-sheet") && shows(cx, "globe-connect"));
    assert_eq!(
        cx.read(|cx| shell.read(cx).connect.read(cx).question.clone()),
        None
    );

    // The card goes when the request does.
    let other = Request {
        device: "other".into(),
        ..request(2)
    };
    desk.say(&shell, cx, &asking(other));
    assert!(shows(cx, "asks-to-join"));
    desk.say(&shell, cx, &joined(Vec::new()));
    assert!(!shows(cx, "asks-to-join"));
}

#[gpui::test]
fn a_device_is_approved_by_its_code_and_can_be_taken_back(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &asking(request(1)));
    click(cx, "join-look");
    desk.wait_for(cx, &[Ask::Open(1)]);
    let open = Request {
        open: true,
        ..request(1)
    };
    desk.say(&shell, cx, &asking(open.clone()));
    assert!(!shows(cx, "join-approve") && shows(cx, "join-refuse"));
    let with_code = Request {
        code: Some("123456".into()),
        ..open
    };
    desk.say(&shell, cx, &asking(with_code.clone()));
    assert!(shows(cx, "connect-code"));
    // Neither key decides anything while no button has the focus.
    cx.simulate_keystrokes("enter space secondary-n secondary-k");
    assert!(desk.asked_nothing() && shows(cx, "join-sheet"));
    click(cx, "join-approve");
    desk.wait_for(cx, &[Ask::Approve(1)]);
    assert!(!shows(cx, "join-approve") && !shows(cx, "join-refuse"));

    // It didn't work, so the choice is there again.
    let failed = Status {
        notice: Some("The device couldn’t be added. Try again.".into()),
        ..asking(with_code.clone())
    };
    desk.say(&shell, cx, &failed);
    click(cx, "join-approve");
    desk.wait_for(cx, &[Ask::Approve(1)]);

    let approved = Request {
        approved: true,
        ..with_code
    };
    let mut status = asking(approved.clone());
    status.devices.push(Device {
        let_in: vec!["friend".into()],
        ..device("phone", None)
    });
    desk.say(&shell, cx, &status);
    assert!(shows(cx, "connect-code") && shows(cx, "join-close"));
    // It has let another one in meanwhile.
    status.devices.push(device("friend", Some("phone")));
    desk.say(&shell, cx, &status);
    click(cx, "join-take-back");
    desk.wait_for(cx, &[removes(&["phone", "friend"]), Ask::Close(1)]);
    assert!(!shows(cx, "join-sheet") && !shows(cx, "asks-to-join"));
}

#[gpui::test]
fn a_request_that_ends_or_comes_again_under_the_sheet_says_so(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &asking(request(1)));
    click(cx, "join-look");
    desk.wait_for(cx, &[Ask::Open(1)]);
    desk.say(&shell, cx, &joined(Vec::new()));
    assert!(shows(cx, "join-close") && !shows(cx, "join-refuse"));
    desk.say(&shell, cx, &asking(request(2)));
    // A new code is made only when the person asks for one.
    assert!(desk.asked_nothing());
    click(cx, "join-again");
    desk.wait_for(cx, &[Ask::Open(2)]);
    click(cx, "join-refuse");
    desk.wait_for(cx, &[Ask::Refuse(2), Ask::Close(2)]);
    assert!(!shows(cx, "join-sheet"));
}

#[gpui::test]
fn the_keyboard_reaches_every_control(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &state(State::Off));
    show_page(cx);
    // Tab through the settings navigation and the header to the switch.
    cx.simulate_accessibility_activation();
    let mut reached_switch = false;
    for _ in 0..crate::shell::Panel::ALL.len() + 4 {
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        let tree = accessibility_tree(cx);
        let focus = tree["gpui_focus"].as_str().unwrap_or_default();
        let control = &tree["nodes"][focus]["aria"];
        if control["role"] == "Switch" && control["label"] == "Globe Connect" {
            reached_switch = true;
            break;
        }
    }
    assert!(reached_switch, "Tab did not reach the Globe Connect switch");
    press(cx, "space");
    desk.wait_for(cx, &[Ask::Switch(true)]);

    // In the sheet, Tab stays among its buttons.
    let with_code = Request {
        open: true,
        code: Some("123456".into()),
        ..request(1)
    };
    desk.say(&shell, cx, &asking(with_code));
    click(cx, "join-look");
    let inside = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let sheet = shell.read(cx).asking.read(cx).focus.clone();
            sheet.contains_focused(window, cx)
        })
    };
    for _ in 0..5 {
        cx.simulate_keystrokes("tab");
        cx.run_until_parked();
        assert!(inside(cx));
    }
    // Approve, refuse, not now, approve, refuse.
    press(cx, "enter");
    desk.wait_for(cx, &[Ask::Refuse(1), Ask::Close(1)]);
}

fn accessibility_tree(cx: &mut VisualTestContext) -> serde_json::Value {
    let tree = cx.update(|window, _| window.debug_a11y_tree_json().unwrap());
    serde_json::from_str(&tree).unwrap()
}

/// Presses and lets go, which is what a focused button waits for.
fn press(cx: &mut VisualTestContext, key: &'static str) {
    let keystroke = gpui::Keystroke::parse(key).unwrap();
    cx.simulate_event(gpui::KeyDownEvent {
        keystroke: keystroke.clone(),
        is_held: false,
        prefer_character_input: false,
    });
    cx.simulate_event(gpui::KeyUpEvent { keystroke });
    cx.run_until_parked();
}

#[gpui::test]
fn quitting_asks_while_other_devices_can_reach_this_computer(cx: &mut TestAppContext) {
    let desk = Desk::new();
    let (shell, cx) = desk.open(cx);
    desk.say(&shell, cx, &state(State::On));
    cx.simulate_accessibility_activation();
    cx.dispatch_action(Quit);
    cx.run_until_parked();
    assert!(shows(cx, "question") && shows(cx, "question-keep"));
    let tree = accessibility_tree(cx);
    assert!(tree["nodes"].as_object().unwrap().values().any(|node| {
        node["aria"]["role"] == "AlertDialog" && node["aria"]["label"] == "Globe Connect is on"
    }));
    click(cx, "question-stay");
    assert!(!shows(cx, "question"));
    desk.say(&shell, cx, &state(State::Off));
    cx.dispatch_action(Quit);
    cx.run_until_parked();
    assert!(!shows(cx, "question"));
}
