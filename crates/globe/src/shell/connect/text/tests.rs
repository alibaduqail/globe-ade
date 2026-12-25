use super::*;

const NEVER: [&str; 6] = ["relay", "channel", "key", "ticket", "entry", "fork"];

/// Each piece of text that a file of the host can say to a person.
fn said(source: &str) -> Vec<String> {
    let code: Vec<&str> = source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect();
    let code = code.join("\n");
    let texts = code.split('"').skip(1).step_by(2);
    let joined = texts.map(|text| {
        let mut parts = text.split("\\\n");
        let first = parts.next().unwrap_or_default().to_owned();
        parts.fold(first, |text, part| text + part.trim_start())
    });
    joined
        .filter(|text| text.contains(' ') && text.starts_with(char::is_uppercase))
        .collect()
}

#[test]
fn what_the_host_says_reaches_the_screen_in_plain_words() {
    let sources = [
        include_str!("../../../../../globe-host/src/connect.rs"),
        include_str!("../../../../../globe-host/src/connect/arrival.rs"),
        include_str!("../../../../../globe-host/src/connect/serve.rs"),
    ];
    let texts: Vec<String> = sources.into_iter().flat_map(said).collect();
    // It found them at all.
    assert!(texts.len() > 25, "{texts:#?}");
    assert!(texts.iter().any(|text| text.contains("relay")));
    for text in texts {
        let shown = plain(&text).to_lowercase();
        for word in NEVER {
            assert!(!shown.contains(word), "{shown}");
        }
    }
    assert_eq!(
        plain("Globe’s relay can’t take this computer now. Globe goes on trying."),
        "Globe Connect can’t take this computer now. Globe goes on trying."
    );
    assert_eq!(
        plain("This computer was removed on another of your devices. Its keys are deleted."),
        "This computer was removed on another of your devices."
    );
}

#[test]
fn the_browser_opens_only_the_page_to_sign_in() {
    let page = Some("https://connect.example/sign-in");
    assert!(may_open(
        "https://connect.example/sign-in?c=1&name=a%20b",
        page
    ));
    for local in ["localhost:8797", "127.0.0.1:8797", "localhost", "127.0.0.1"] {
        assert!(may_open(&format!("http://{local}/sign-in?c=1"), None));
    }
    for other in [
        "https://connect.example.evil/sign-in?c=1",
        "https://connect.example/sign-in.evil?c=1",
        "https://connect.example/other?c=1",
        "http://connect.example/sign-in?c=1",
        "http://localhost.evil/sign-in",
        "http://localhost:80@evil.example/",
        "http://127.0.0.10/sign-in",
        "http://localhost:99999/",
        "http://localhost:8797",
        "https://connect.example/sign-in?c=1\nfile:///",
        "file:///etc/hosts",
        "",
    ] {
        assert!(!may_open(other, page), "{other}");
    }
    assert!(!may_open("https://connect.example/sign-in?c=1", None));
}

fn device(id: &str, kind: Kind, by: Option<&str>) -> Device {
    Device {
        id: id.into(),
        name: id.to_uppercase(),
        kind,
        this: false,
        connected: false,
        online: false,
        added_by: by.map(str::to_uppercase),
        added_by_id: by.map(str::to_owned),
        removing: false,
    }
}

#[test]
fn a_device_says_what_it_is_and_how_it_stands() {
    let mut box_ = device("box", Kind::Server, Some("mac"));
    let says = |device: &Device, state| device_status(device, &state);
    assert_eq!(says(&box_, State::On), "Server, off, approved by MAC");
    assert_eq!(says(&box_, State::Off), "Server, approved by MAC");
    box_.online = true;
    assert_eq!(says(&box_, State::On), "Server, on, approved by MAC");
    box_.removing = true;
    assert_eq!(
        says(&box_, State::On),
        "Removed here. Your other devices don’t know it yet."
    );
    let mut phone = device("phone", Kind::Phone, None);
    assert_eq!(says(&phone, State::On), "Phone");
    phone.connected = true;
    assert_eq!(says(&phone, State::On), "Phone, on");
    phone.this = true;
    assert_eq!(says(&phone, State::On), "This computer");
    assert_eq!(name("", Kind::Phone), "Phone without a name");
}

#[test]
fn removing_names_the_devices_that_the_removed_one_had_let_in() {
    let mac = Device {
        this: true,
        ..device("mac", Kind::Computer, Some("phone"))
    };
    let gone = Device {
        removing: true,
        ..device("gone", Kind::Phone, Some("phone"))
    };
    let mut devices = vec![
        device("phone", Kind::Phone, None),
        mac,
        gone,
        device("box", Kind::Server, Some("phone")),
        device("other", Kind::Computer, Some("mac")),
    ];
    // Neither this computer nor one that is going already.
    let asked = removal("phone", &devices).unwrap();
    assert_eq!(asked.also, [("box".into(), "BOX".into())]);
    assert_eq!(asked.all("phone"), ["phone", "box"]);
    assert_eq!(asked.all_label().as_deref(), Some("Remove both"));
    assert!(asked.had.starts_with("It had let these in."));
    assert_eq!(removal("other", &devices).unwrap().all_label(), None);
    assert_eq!(removal("mac", &devices), None);
    assert_eq!(removal("nobody", &devices), None);

    devices.push(Device {
        name: "PHONE".into(),
        ..device("second", Kind::Phone, Some("phone"))
    });
    devices.push(device("grandchild", Kind::Computer, Some("second")));
    let asked = removal("phone", &devices).unwrap();
    assert_eq!(asked.all("phone"), ["phone", "box", "second"]);
    assert_eq!(asked.all_label().as_deref(), Some("Remove all 3"));
    assert_eq!(
        removal("second", &devices).unwrap().all("second"),
        ["second", "grandchild"]
    );
}

#[test]
fn leaving_says_when_nobody_is_left_to_approve() {
    let mac = Device {
        this: true,
        ..device("mac", Kind::Computer, None)
    };
    let again = |devices: &[Device]| leaving(devices).contains("started again");
    let server = device("box", Kind::Server, None);
    assert!(!again(std::slice::from_ref(&mac)));
    assert!(again(&[mac.clone(), server.clone()]));
    assert!(!again(&[mac, server, device("phone", Kind::Phone, None)]));
}

#[test]
fn every_state_is_either_joining_or_standing_or_neither() {
    let compare = |by: Option<&str>, approved| State::Compare {
        round: 1,
        code: "123456".into(),
        by: by.map(str::to_owned),
        approved,
    };
    for state in [
        State::SigningIn { link: "".into() },
        State::Waiting,
        compare(None, false),
        compare(Some("Phone"), true),
        State::Confirmed {
            code: "123456".into(),
            by: None,
        },
    ] {
        assert!(joining(&state).is_some() && standing(&state).is_none());
    }
    for state in [State::NotSetUp, State::SignedOut, State::Leaving] {
        assert!(joining(&state).is_none() && standing(&state).is_none());
    }
    let shown = compare(Some("Phone"), false);
    let step = joining(&shown).unwrap();
    assert_eq!(step.name, Some("Phone"));
    assert_eq!(step.text, "has to show this code too:");

    let next = |state: State| standing(&state).unwrap().next.map(|(_, ask)| ask);
    let trouble = |fix| State::Trouble {
        why: "Why".into(),
        fix,
    };
    assert_eq!(next(State::Off), None);
    assert_eq!(next(State::On), None);
    assert_eq!(next(trouble(Fix::Wait)), Some(Ask::Retry));
    assert_eq!(next(trouble(Fix::Update)), None);
    assert_eq!(next(trouble(Fix::JoinAgain)), Some(Ask::SignIn));
    assert!(!standing(&State::Off).unwrap().on);
    assert!(standing(&trouble(Fix::Wait)).unwrap().on);
}

#[test]
fn a_request_says_how_far_it_is() {
    let mut asks = Request {
        join: 1,
        device: "a".into(),
        name: "A".into(),
        kind: Kind::Phone,
        open: true,
        code: None,
        approved: false,
    };
    assert!(request(&asks).text.starts_with("Waiting"));
    asks.open = false;
    assert!(request(&asks).text.starts_with("The connection was lost"));
    asks.code = Some("123456".into());
    assert_eq!(request(&asks).text, "It has to show this code too:");
    asks.approved = true;
    assert_eq!(request(&asks).after, " is in");
    assert_eq!(code("123456"), "123 456");
    assert_eq!(spoken("123 456"), "1, 2, 3, 4, 5, 6");
}
