//! Messages as the gateway reads them, and what its answers change.
use super::*;

fn text(message: &[u8]) -> (u8, serde_json::Value) {
    let (tag, body) = message.split_first().expect("tag");
    (*tag, serde_json::from_slice(body).expect("json"))
}

/// What the commands send, in order.
fn sent(
    keys: &mut Keys,
    commands: impl IntoIterator<Item = Command>,
) -> Vec<(u8, serde_json::Value)> {
    commands
        .into_iter()
        .flat_map(|command| keys.messages(command))
        .map(|message| text(&message))
        .collect()
}

fn down(usage: u8) -> (u8, serde_json::Value) {
    (0x06, json!({ "type": "down", "usage": usage }))
}

fn up(usage: u8) -> (u8, serde_json::Value) {
    (0x06, json!({ "type": "up", "usage": usage }))
}

fn screen(body: &str) -> Vec<u8> {
    let mut out = vec![SCREEN];
    out.extend(body.as_bytes());
    out
}

const UPRIGHT: &str = r#"{"width":1179,"height":2556,"orientation":"portrait"}"#;

#[test]
fn a_touch_is_a_fraction_of_the_screen_kept_inside_it() {
    let mut keys = Keys::default();
    let begin = sent(&mut keys, [Command::Touch(Phase::Begin, 0.25, 1.5)]);
    assert_eq!(
        begin,
        [(0x03, json!({ "type": "begin", "x": 0.25, "y": 1.0 }))]
    );
    let end = sent(&mut keys, [Command::Touch(Phase::End, f32::NAN, 0.)]);
    assert_eq!(end[0].1["x"], json!(0.5));
}

#[test]
fn buttons_and_keys_use_the_names_and_usages_simlock_reads() {
    let mut keys = Keys::default();
    assert_eq!(
        sent(&mut keys, press(Press::Recents)),
        [(0x04, json!({ "button": "app_switcher" }))]
    );
    assert_eq!(sent(&mut keys, press(Press::Enter)), [down(0x28), up(0x28)]);
    assert_eq!(
        sent(&mut keys, press(Press::Delete)),
        [down(0x2a), up(0x2a)]
    );
}

#[test]
fn typed_text_becomes_us_keyboard_presses_with_shift_where_needed() {
    let mut keys = Keys::default();
    let commands = typed("aB!").expect("typable");
    assert_eq!(
        sent(&mut keys, commands),
        [
            down(0x04),
            up(0x04),
            down(0xe1),
            down(0x05),
            up(0x05),
            up(0xe1),
            down(0xe1),
            down(0x1e),
            up(0x1e),
            up(0xe1),
        ]
    );
    assert!(
        sent(&mut keys, [Command::Lift]).is_empty(),
        "nothing stays down"
    );
    assert_eq!(usage('0'), Some((0x27, false)));
    assert_eq!(usage('?'), Some((0x38, true)));
    assert_eq!(usage('\''), Some((0x34, false)));
}

#[test]
fn text_a_us_keyboard_cannot_type_is_refused_whole() {
    assert_eq!(typed("café"), Err(UNTYPABLE));
    assert_eq!(typed("tab\there"), Err(UNTYPABLE));
    assert_eq!(typed(""), Err(UNTYPABLE));
    assert_eq!(typed(&"a".repeat(257)), Err(UNTYPABLE));
}

#[test]
fn a_key_comes_up_only_after_globe_pressed_it_and_repeats_while_held() {
    let mut keys = Keys::default();
    assert!(sent(&mut keys, [Command::Key(Stroke::Up, 0x04)]).is_empty());
    let held = [
        Command::Key(Stroke::Down, 0x04),
        Command::Key(Stroke::Down, 0x04),
        Command::Key(Stroke::Up, 0x04),
        Command::Key(Stroke::Up, 0x04),
    ];
    assert_eq!(sent(&mut keys, held), [down(0x04), down(0x04), up(0x04)]);
}

#[test]
fn modifiers_follow_the_keyboard_and_command_stays_on_this_computer() {
    let mut keys = Keys::default();
    let shift = Modifiers {
        shift: true,
        platform: true,
        ..Modifiers::default()
    };
    assert_eq!(sent(&mut keys, [Command::Modifiers(shift)]), [down(0xe1)]);
    assert!(sent(&mut keys, [Command::Modifiers(shift)]).is_empty());
    let others = Modifiers {
        control: true,
        alt: true,
        function: true,
        ..Modifiers::default()
    };
    assert_eq!(
        sent(&mut keys, [Command::Modifiers(others)]),
        [down(0xe0), up(0xe1), down(0xe2)]
    );
    assert_eq!(
        sent(&mut keys, [Command::Modifiers(Modifiers::none())]),
        [up(0xe0), up(0xe2)]
    );
}

#[test]
fn lifting_releases_every_held_key_once_with_modifiers_last() {
    let mut keys = Keys::default();
    sent(
        &mut keys,
        [
            Command::Modifiers(Modifiers::shift()),
            Command::Key(Stroke::Down, 0x52),
            Command::Key(Stroke::Down, 0x04),
        ],
    );
    assert_eq!(
        sent(&mut keys, [Command::Lift]),
        [up(0x04), up(0x52), up(0xe1)]
    );
    assert!(sent(&mut keys, [Command::Lift, Command::Key(Stroke::Up, 0x04)]).is_empty());
}

#[test]
fn keys_are_read_as_gpui_names_them_whatever_shift_made_of_them() {
    for (key, usage) in [
        ("a", 0x04),
        ("A", 0x04),
        ("1", 0x1e),
        ("!", 0x1e),
        ("/", 0x38),
        ("?", 0x38),
        ("enter", 0x28),
        ("escape", 0x29),
        ("backspace", 0x2a),
        ("tab", 0x2b),
        ("space", 0x2c),
        ("delete", 0x4c),
        ("right", 0x4f),
        ("left", 0x50),
        ("down", 0x51),
        ("up", 0x52),
    ] {
        assert_eq!(keyboard(key), Some(usage), "{key}");
    }
    for key in ["f1", "home", "pageup", "ö", "shift", ""] {
        assert_eq!(keyboard(key), None, "{key}");
    }
}

#[test]
fn input_opens_once_admitted_whichever_message_comes_first() {
    // Simlock's order, and a gateway that never describes the screen.
    let mut admitted = Admission::default();
    assert!(matches!(
        admitted.heard(&[ADMITTED]).as_slice(),
        [Event::Input(InputState::Ready)]
    ));
    assert!(admitted.open());
    assert!(matches!(
        admitted.heard(&screen(UPRIGHT)).as_slice(),
        [Event::Screen(_)]
    ));

    // The screen first, which T3 Code also reads.
    let mut described = Admission::default();
    let events = described.heard(&screen(UPRIGHT));
    let [Event::Screen(seen)] = events.as_slice() else {
        panic!("{events:?}");
    };
    assert_eq!((seen.width, seen.height), (1179., 2556.));
    assert_eq!(seen.orientation, Orientation::Portrait);
    assert!(!described.open());
    assert!(matches!(
        described.heard(&[ADMITTED]).as_slice(),
        [Event::Input(InputState::Ready)]
    ));
    assert!(described.open());
}

#[test]
fn a_device_without_input_says_so_after_it_is_admitted() {
    let mut phone = Admission::default();
    phone.heard(&[ADMITTED]);
    let events = phone.heard(&screen(
        r#"{"width":1,"height":1,"orientation":"portrait","inputUnavailable":true}"#,
    ));
    assert!(matches!(
        events.as_slice(),
        [Event::Screen(_), Event::Input(InputState::Off(NO_INPUT))]
    ));
    assert!(!phone.open());
}

#[test]
fn only_a_change_is_reported_and_anything_else_is_ignored() {
    let mut gate = Admission::default();
    gate.heard(&[ADMITTED]);
    assert_eq!(gate.heard(&screen(UPRIGHT)).len(), 1);
    assert!(gate.heard(&screen(UPRIGHT)).is_empty());
    assert!(gate.heard(&[ADMITTED]).is_empty());
    assert!(gate.heard(b"\x82not json").is_empty());
    assert!(gate.heard(br#"{"width":2}"#).is_empty());
    assert!(gate.heard(&[0x90]).is_empty());
    assert!(gate.heard(&[]).is_empty());
    let turned = gate.heard(&screen(
        r#"{"width":1179,"height":2556,"orientation":"landscape_left"}"#,
    ));
    let [Event::Screen(seen)] = turned.as_slice() else {
        panic!("{turned:?}");
    };
    assert_eq!(seen.orientation, Orientation::LandscapeLeft);
    assert!(gate.open());
}

#[test]
fn a_close_says_whether_the_lease_or_only_input_ended() {
    assert!(matches!(
        closed(4001, "expired"),
        Event::Gone("The lease expired.")
    ));
    assert!(matches!(
        closed(4001, "lease ended"),
        Event::Gone("Simlock ended the lease.")
    ));
    assert!(matches!(
        closed(4001, "identity expired"),
        Event::Failed(REFUSED)
    ));
    assert!(matches!(
        closed(4003, "token revoked"),
        Event::Failed(REFUSED)
    ));
    assert!(matches!(
        closed(1013, ""),
        Event::Input(InputState::Off(UNAVAILABLE))
    ));
    assert!(matches!(
        closed(1011, "Worker w1 stopped answering"),
        Event::Input(InputState::Off(LOST))
    ));
}
